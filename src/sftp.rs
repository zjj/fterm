use std::{
    ffi::CString,
    fmt,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use async_channel::{Receiver, Sender};
use async_process::{Child, ChildStdin, ChildStdout, Command};
use futures_lite::{
    future,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
};
use warpui::r#async::FutureExt;

use crate::ssh::Transport;

const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const FSTAT: u8 = 8;
const REMOVE: u8 = 13;
const MKDIR: u8 = 14;
const RMDIR: u8 = 15;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const ATTRS: u8 = 105;
const OK: u32 = 0;
const EOF: u32 = 1;
const MISSING: u32 = 2;
const PERMISSION_DENIED: u32 = 3;
const FAILURE: u32 = 4;
const FILE_EXISTS: u32 = 11;
const ID: [u8; 4] = 1u32.to_be_bytes();
const CHUNK: usize = 64 * 1024;
const MAX_PACKET: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Upload,
    Download,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FileKind {
    Regular,
    Missing,
    Other,
}

pub(super) fn file_check_error_message(error: &anyhow::Error) -> &'static str {
    if matches!(
        error.downcast_ref::<SftpStatus>(),
        Some(SftpStatus(PERMISSION_DENIED))
    ) {
        "Cannot check the path: permission denied."
    } else if error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|err| err.kind() == ErrorKind::TimedOut)
    {
        "The remote path check timed out."
    } else {
        "Cannot verify the remote path."
    }
}

#[derive(Clone, Copy)]
pub(super) struct Progress {
    pub copied: u64,
    pub total: u64,
}

pub(super) enum Outcome {
    Saved(u64),
    Cancelled,
}

#[derive(Debug)]
pub(super) struct DestinationExists;

impl fmt::Display for DestinationExists {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "The destination already exists. It won't be overwritten or merged. Choose a different name.",
        )
    }
}

impl std::error::Error for DestinationExists {}

struct Reporter<'a> {
    events: &'a Sender<Progress>,
    last: Instant,
}

impl Reporter<'_> {
    fn update(&mut self, copied: u64, total: u64) {
        if copied == 0 || copied == total || self.last.elapsed() >= Duration::from_millis(100) {
            let _ = self.events.try_send(Progress { copied, total });
            self.last = Instant::now();
        }
    }
}

#[derive(Debug)]
enum TreeEntry {
    Directory(PathBuf),
    File(PathBuf, u64),
}

fn scan_tree(root: &Path, cancel: &Receiver<()>) -> Result<Option<(Vec<TreeEntry>, u64)>> {
    let mut pending = vec![PathBuf::new()];
    let mut entries = Vec::new();
    let mut total = 0u64;
    while let Some(directory) = pending.pop() {
        if cancel.is_closed() {
            return Ok(None);
        }
        let absolute = root.join(&directory);
        for entry in fs::read_dir(&absolute)
            .with_context(|| format!("Cannot list {}", absolute.display()))?
        {
            if cancel.is_closed() {
                return Ok(None);
            }
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().context("Folder contains a non-UTF-8 name")?;
            ensure!(
                !name.chars().any(char::is_control),
                "Folder contains a control character in an entry name"
            );
            let relative = directory.join(name);
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)
                .with_context(|| format!("Cannot check {}", path.display()))?;
            if metadata.is_dir() {
                pending.push(relative.clone());
                entries.push(TreeEntry::Directory(relative));
            } else if metadata.is_file() {
                total = total
                    .checked_add(metadata.len())
                    .context("Folder is too large to upload")?;
                entries.push(TreeEntry::File(relative, metadata.len()));
            } else {
                bail!(
                    "Cannot upload {}: symbolic links and special files are not followed",
                    path.display()
                );
            }
        }
    }
    Ok(Some((entries, total)))
}

fn open_tree_file(root: &File, relative: &Path) -> Result<File> {
    let mut parent = None;
    let mut components = relative.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        let parent_fd = parent.as_ref().unwrap_or(root).as_raw_fd();
        let name = CString::new(name.as_bytes())?;
        // Walk from the opened root without following a directory replaced by a symlink.
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if components.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        let fd = unsafe { libc::openat(parent_fd, name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if components.peek().is_none() {
            return Ok(file);
        }
        parent = Some(file);
    }
    bail!("Invalid path inside the upload folder")
}

fn open_upload_file(path: &Path, no_follow: bool) -> Result<File> {
    let flags = libc::O_NONBLOCK | if no_follow { libc::O_NOFOLLOW } else { 0 };
    OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .with_context(|| format!("Cannot open {}", path.display()))
}

impl Transport {
    async fn sftp(&self) -> Result<(Child, Client<ChildStdin, ChildStdout>)> {
        let mut child = Command::new("/usr/bin/ssh")
            .arg("-s")
            .args(self.args(false))
            .arg("sftp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("Cannot start the SFTP subsystem")?;
        let client = Client::connect(
            child.stdin.take().context("Missing SFTP input pipe")?,
            child.stdout.take().context("Missing SFTP output pipe")?,
        )
        .with_timeout(TIMEOUT)
        .await
        .context("SFTP negotiation timed out")?
        .context("Cannot negotiate SFTP with the SSH host")?;
        Ok((child, client))
    }

    pub async fn file_kind(&self, path: &str) -> Result<FileKind> {
        async {
            let (_child, mut client) = self.sftp().await?;
            client.file_kind(path).await
        }
        .with_timeout(Duration::from_secs(3))
        .await
        .map_err(|_| std::io::Error::from(ErrorKind::TimedOut))
        .context("SFTP file check timed out")?
    }

    pub async fn transfer_file(
        &self,
        direction: Direction,
        local: &Path,
        remote: &str,
        cancel: &Receiver<()>,
        events: &Sender<Progress>,
    ) -> Result<Outcome> {
        ensure!(
            local.is_absolute() && Path::new(remote).is_absolute(),
            "File transfer requires absolute paths"
        );
        let mut progress = Reporter {
            events,
            last: Instant::now(),
        };
        match direction {
            Direction::Upload => {
                let file = open_upload_file(local, false)?;
                self.upload_file(local, file, remote, cancel, &mut progress)
                    .await
            }
            Direction::Download => self.download(remote, local, cancel, &mut progress).await,
        }
    }

    pub async fn upload_drop(
        &self,
        local: &Path,
        remote: &str,
        cancel: &Receiver<()>,
        events: &Sender<Progress>,
    ) -> Result<Outcome> {
        ensure!(
            local.is_absolute() && Path::new(remote).is_absolute(),
            "File transfer requires absolute paths"
        );
        if cancel.is_closed() {
            return Ok(Outcome::Cancelled);
        }
        let metadata = fs::symlink_metadata(local)
            .with_context(|| format!("Cannot check {}", local.display()))?;
        let mut progress = Reporter {
            events,
            last: Instant::now(),
        };
        if metadata.is_file() {
            let file = open_upload_file(local, true)?;
            self.upload_file(local, file, remote, cancel, &mut progress)
                .await
        } else if metadata.is_dir() {
            self.upload_folder(local, remote, cancel, &mut progress)
                .await
        } else {
            bail!(
                "Cannot upload {}: symbolic links and special files are not followed",
                local.display()
            )
        }
    }

    async fn upload_file(
        &self,
        local: &Path,
        mut file: File,
        remote: &str,
        cancel: &Receiver<()>,
        progress: &mut Reporter<'_>,
    ) -> Result<Outcome> {
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file(),
            "{} is not a regular file",
            local.display()
        );
        let total = metadata.len();
        let parent = Path::new(remote)
            .parent()
            .context("Missing remote destination folder")?;
        let temp = parent.join(format!(".fterm-{}.part", uuid::Uuid::new_v4()));
        let temp = temp.to_str().context("Invalid remote destination folder")?;
        let Some((child, mut client)) = cancellable(cancel, self.sftp()).await? else {
            return Ok(Outcome::Cancelled);
        };
        client.require_vacant_destination(remote).await?;
        if cancel.is_closed() {
            return Ok(Outcome::Cancelled);
        }
        // WRITE | CREAT | EXCL, with private permissions.
        let handle = client
            .open(temp, 0x2a, Some(0o600))
            .await
            .with_context(|| format!("Cannot create temporary file {temp}"))?;

        let result = async {
            let Some(copied) = cancellable(
                cancel,
                client.upload(&handle, &mut file, total, |copied| {
                    progress.update(copied, total)
                }),
            )
            .await?
            else {
                return Ok(Outcome::Cancelled);
            };
            client.status(CLOSE, &string(&handle)?).await?;
            if cancel.is_closed() {
                return Ok(Outcome::Cancelled);
            }
            let mut paths = string(temp.as_bytes())?;
            append_string(&mut paths, remote.as_bytes())?;
            // SFTP v3 RENAME refuses an existing destination, unlike posix-rename.
            let result = client.status(RENAME, &paths).await;
            client
                .check_destination_result(remote, result)
                .await
                .context("Cannot save the remote file")?;
            Ok(Outcome::Saved(copied))
        }
        .await;
        drop(client);
        drop(child);
        self.finish_upload(result, temp, &[(REMOVE, temp.to_owned())])
            .await
    }

    async fn upload_folder(
        &self,
        local: &Path,
        remote: &str,
        cancel: &Receiver<()>,
        progress: &mut Reporter<'_>,
    ) -> Result<Outcome> {
        let root = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(local)
            .with_context(|| format!("Cannot open folder {}", local.display()))?;
        let Some((child, mut client)) = cancellable(cancel, self.sftp()).await? else {
            return Ok(Outcome::Cancelled);
        };
        client.require_vacant_destination(remote).await?;
        let Some((entries, total)) = scan_tree(local, cancel)? else {
            return Ok(Outcome::Cancelled);
        };
        if cancel.is_closed() {
            return Ok(Outcome::Cancelled);
        }
        let result = client.mkdir(remote).await;
        client
            .check_destination_result(remote, result)
            .await
            .with_context(|| format!("Cannot create remote folder {remote}"))?;
        let mut created = vec![(RMDIR, remote.to_owned())];
        let result = async {
            let mut copied = 0;
            progress.update(0, total);
            for entry in entries {
                if cancel.is_closed() {
                    return Ok(Outcome::Cancelled);
                }
                let relative = match &entry {
                    TreeEntry::Directory(path) | TreeEntry::File(path, _) => path,
                };
                let target = Path::new(remote).join(relative);
                let target = target.to_str().context("Invalid remote path")?;
                match entry {
                    TreeEntry::Directory(_) => {
                        client
                            .mkdir(target)
                            .await
                            .with_context(|| format!("Cannot create remote folder {target}"))?;
                        created.push((RMDIR, target.to_owned()));
                    }
                    TreeEntry::File(relative, size) => {
                        let source = local.join(&relative);
                        let mut file = open_tree_file(&root, &relative)
                            .with_context(|| format!("Cannot open {}", source.display()))?;
                        let metadata = file.metadata()?;
                        ensure!(
                            metadata.is_file() && metadata.len() == size,
                            "{} changed during the upload",
                            source.display()
                        );
                        let handle = client
                            .open(target, 0x2a, Some(0o600))
                            .await
                            .with_context(|| format!("Cannot create remote file {target}"))?;
                        created.push((REMOVE, target.to_owned()));
                        let Some(bytes) = cancellable(
                            cancel,
                            client.upload(&handle, &mut file, size, |bytes| {
                                progress.update(copied + bytes, total)
                            }),
                        )
                        .await
                        .with_context(|| format!("Cannot upload {}", source.display()))?
                        else {
                            return Ok(Outcome::Cancelled);
                        };
                        client.status(CLOSE, &string(&handle)?).await?;
                        copied += bytes;
                    }
                }
            }
            if cancel.is_closed() {
                return Ok(Outcome::Cancelled);
            }
            Ok(Outcome::Saved(copied))
        }
        .await;
        drop(client);
        drop(child);
        self.finish_upload(result, remote, &created).await
    }

    async fn finish_upload(
        &self,
        result: Result<Outcome>,
        root: &str,
        created: &[(u8, String)],
    ) -> Result<Outcome> {
        if matches!(result, Ok(Outcome::Saved(_))) {
            return result;
        }
        // Cancellation can interrupt a packet. Use a fresh channel for cleanup.
        let cleanup = async {
            let (_child, mut client) = self.sftp().await?;
            for (op, path) in created.iter().rev() {
                let reply = client.request(*op, &string(path.as_bytes())?).await?;
                match reply.code()? {
                    OK | MISSING => (),
                    code => {
                        return Err(status_error(code))
                            .with_context(|| format!("Cannot remove {path}"));
                    }
                }
            }
            Ok(())
        }
        .await;
        if let Err(cleanup) = cleanup {
            return match result {
                Err(err) => Err(err.context(format!("Could not clean up {root}: {cleanup:#}"))),
                Ok(_) => bail!("Transfer cancelled, but could not clean up {root}: {cleanup:#}"),
            };
        }
        result
    }

    async fn download(
        &self,
        remote: &str,
        local: &Path,
        cancel: &Receiver<()>,
        progress: &mut Reporter<'_>,
    ) -> Result<Outcome> {
        match fs::symlink_metadata(local) {
            Ok(_) => return Err(DestinationExists.into()),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("Cannot check {}", local.display()));
            }
        }
        let parent = local.parent().context("Missing local destination folder")?;
        let mut temp = tempfile::Builder::new()
            .prefix(".fterm-")
            .tempfile_in(parent)
            .with_context(|| format!("Cannot create a temporary file in {}", parent.display()))?;
        let Some(copied) = cancellable(cancel, async {
            let (_child, mut client) = self.sftp().await?;
            ensure!(
                client.file_kind(remote).await? == FileKind::Regular,
                "{remote} is not a regular file or no longer exists"
            );
            let handle = client.open(remote, 1, None).await?;
            let attrs = client
                .stat(FSTAT, &handle)
                .await?
                .context("Remote file is no longer available")?;
            ensure!(attrs.is_file()?, "{remote} is not a regular file");
            let total = attrs
                .size
                .context("SFTP server did not report the file size")?;
            let copied = client
                .download(&handle, temp.as_file_mut(), total, progress)
                .await?;
            client.status(CLOSE, &string(&handle)?).await?;
            Ok(copied)
        })
        .await?
        else {
            return Ok(Outcome::Cancelled);
        };
        temp.as_file()
            .sync_all()
            .context("Cannot finish writing the local file")?;
        if cancel.is_closed() {
            return Ok(Outcome::Cancelled);
        }
        temp.persist_noclobber(local)
            .map_err(|err| {
                if err.error.kind() == ErrorKind::AlreadyExists {
                    DestinationExists.into()
                } else {
                    anyhow::Error::from(err.error)
                }
            })
            .with_context(|| format!("Cannot save {}", local.display()))?;
        Ok(Outcome::Saved(copied))
    }
}

pub(super) async fn cancellable<T>(
    cancel: &Receiver<()>,
    work: impl Future<Output = Result<T>>,
) -> Result<Option<T>> {
    future::or(
        async {
            let _ = cancel.recv().await;
            Ok(None)
        },
        async { work.await.map(Some) },
    )
    .await
}

struct Client<I, O> {
    input: I,
    output: O,
}

impl<I: AsyncWrite + Unpin, O: AsyncRead + Unpin> Client<I, O> {
    async fn connect(mut input: I, mut output: O) -> Result<Self> {
        input.write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3]).await?;
        ensure!(
            packet(&mut output).await?.starts_with(&[2, 0, 0, 0, 3]),
            "Expected SFTP version 3"
        );
        Ok(Self { input, output })
    }

    async fn request(&mut self, op: u8, data: &[u8]) -> Result<Reply> {
        ensure!(data.len() <= MAX_PACKET - 5, "SFTP request too large");
        async {
            self.input
                .write_all(&((data.len() + 5) as u32).to_be_bytes())
                .await?;
            self.input.write_all(&[op]).await?;
            self.input.write_all(&ID).await?;
            self.input.write_all(data).await?;
            let reply = packet(&mut self.output).await?;
            ensure!(reply.get(1..5) == Some(&ID), "Unexpected SFTP reply ID");
            Ok(Reply(reply))
        }
        .with_timeout(TIMEOUT)
        .await
        .context("SFTP request timed out")?
    }

    async fn status(&mut self, op: u8, data: &[u8]) -> Result<()> {
        match self.request(op, data).await?.code()? {
            OK => Ok(()),
            code => Err(status_error(code)),
        }
    }

    async fn stat(&mut self, op: u8, value: &[u8]) -> Result<Option<Attributes>> {
        let reply = self.request(op, &string(value)?).await?;
        if reply.kind() == STATUS && reply.code()? == MISSING {
            return Ok(None);
        }
        Ok(Some(Attributes::parse(reply.expect(ATTRS)?)?))
    }

    async fn require_vacant_destination(&mut self, path: &str) -> Result<()> {
        ensure!(
            self.stat(LSTAT, path.as_bytes()).await?.is_none(),
            DestinationExists
        );
        Ok(())
    }

    async fn check_destination_result(&mut self, path: &str, result: Result<()>) -> Result<()> {
        let Err(err) = result else {
            return Ok(());
        };
        match err.downcast_ref::<SftpStatus>().map(|status| status.0) {
            Some(FILE_EXISTS) => Err(err.context(DestinationExists)),
            // SFTP v3 can report a name collision as a generic failure.
            Some(FAILURE) => match self.stat(LSTAT, path.as_bytes()).await {
                Ok(Some(_)) => Err(err.context(DestinationExists)),
                Ok(None) => Err(err),
                Err(check) => Err(err.context(format!("Cannot check the destination: {check:#}"))),
            },
            _ => Err(err),
        }
    }

    async fn file_kind(&mut self, path: &str) -> Result<FileKind> {
        match self.stat(STAT, path.as_bytes()).await? {
            None => Ok(FileKind::Missing),
            Some(attrs) if attrs.is_file()? => Ok(FileKind::Regular),
            Some(_) => Ok(FileKind::Other),
        }
    }

    async fn open(&mut self, path: &str, flags: u32, mode: Option<u32>) -> Result<Vec<u8>> {
        let mut args = string(path.as_bytes())?;
        args.extend(flags.to_be_bytes());
        args.extend(if mode.is_some() { 4u32 } else { 0u32 }.to_be_bytes());
        if let Some(mode) = mode {
            args.extend(mode.to_be_bytes());
        }
        let response = self.request(OPEN, &args).await?;
        Ok(read_string(response.expect(HANDLE)?)?.to_vec())
    }

    async fn mkdir(&mut self, path: &str) -> Result<()> {
        let mut args = string(path.as_bytes())?;
        args.extend(4u32.to_be_bytes());
        args.extend(0o700u32.to_be_bytes());
        self.status(MKDIR, &args).await
    }

    async fn upload(
        &mut self,
        handle: &[u8],
        file: &mut File,
        total: u64,
        mut progress: impl FnMut(u64),
    ) -> Result<u64> {
        let mut copied = 0;
        let mut buffer = vec![0; CHUNK];
        let mut data = string(handle)?;
        let prefix = data.len();
        progress(copied);
        loop {
            let count = file
                .read(&mut buffer)
                .context("Cannot read the local file")?;
            if count == 0 {
                break;
            }
            ensure!(
                count as u64 <= total - copied,
                "The local file grew during the transfer"
            );
            data.truncate(prefix);
            data.extend(copied.to_be_bytes());
            append_string(&mut data, &buffer[..count])?;
            self.status(WRITE, &data)
                .await
                .context("Cannot write the remote file")?;
            copied += count as u64;
            progress(copied);
        }
        ensure!(copied == total, "The local file shrank during the transfer");
        Ok(copied)
    }

    async fn download(
        &mut self,
        handle: &[u8],
        file: &mut File,
        total: u64,
        progress: &mut Reporter<'_>,
    ) -> Result<u64> {
        let mut copied = 0u64;
        let mut args = string(handle)?;
        let prefix = args.len();
        progress.update(copied, total);
        loop {
            args.truncate(prefix);
            args.extend(copied.to_be_bytes());
            args.extend((CHUNK as u32).to_be_bytes());
            let reply = self
                .request(READ, &args)
                .await
                .context("Cannot read the remote file")?;
            if reply.kind() == STATUS && reply.code()? == EOF {
                break;
            }
            let bytes = read_string(reply.expect(DATA)?)?;
            ensure!(
                !bytes.is_empty() && bytes.len() <= CHUNK,
                "Invalid SFTP data length"
            );
            ensure!(
                bytes.len() as u64 <= total - copied,
                "The remote file grew during the transfer"
            );
            file.write_all(bytes)
                .context("Cannot write the local file")?;
            copied += bytes.len() as u64;
            progress.update(copied, total);
        }
        ensure!(
            copied == total,
            "The remote file shrank during the transfer"
        );
        Ok(copied)
    }
}

struct Attributes {
    size: Option<u64>,
    mode: Option<u32>,
}

impl Attributes {
    fn parse(mut data: &[u8]) -> Result<Self> {
        let flags = u32::from_be_bytes(take(&mut data)?);
        let size = (flags & 1 != 0)
            .then(|| take(&mut data).map(u64::from_be_bytes))
            .transpose()?;
        if flags & 2 != 0 {
            let _ = take::<8>(&mut data)?; // owner and group
        }
        let mode = (flags & 4 != 0)
            .then(|| take(&mut data).map(u32::from_be_bytes))
            .transpose()?;
        Ok(Self { size, mode })
    }

    fn is_file(&self) -> Result<bool> {
        let mode = self.mode.context("SFTP server omitted file permissions")?;
        Ok(mode & 0o170000 == 0o100000)
    }
}

struct Reply(Vec<u8>);

impl Reply {
    fn kind(&self) -> u8 {
        self.0[0]
    }

    fn code(&self) -> Result<u32> {
        ensure!(
            self.kind() == STATUS,
            "Expected SFTP status, got packet {}",
            self.kind()
        );
        Ok(u32::from_be_bytes(take(&mut &self.0[5..])?))
    }

    fn expect(&self, kind: u8) -> Result<&[u8]> {
        if self.kind() == STATUS {
            return Err(status_error(self.code()?));
        }
        ensure!(
            self.kind() == kind,
            "Unexpected SFTP reply type {}",
            self.kind()
        );
        Ok(&self.0[5..])
    }
}

#[derive(Debug)]
struct SftpStatus(u32);

impl fmt::Display for SftpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.0;
        let message = match code {
            EOF => "Unexpected end of file",
            MISSING => "File or folder does not exist",
            PERMISSION_DENIED => "Permission denied",
            8 => "Operation not supported",
            FILE_EXISTS => "The destination already exists",
            _ => "Operation failed",
        };
        write!(f, "{message} (SFTP status {code})")
    }
}

impl std::error::Error for SftpStatus {}

fn status_error(code: u32) -> anyhow::Error {
    SftpStatus(code).into()
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (word, rest) = data.split_first_chunk().context("Truncated SFTP reply")?;
    *data = rest;
    Ok(*word)
}

fn read_string(mut data: &[u8]) -> Result<&[u8]> {
    let length = u32::from_be_bytes(take(&mut data)?) as usize;
    data.get(..length).context("Truncated SFTP string")
}

fn append_string(to: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    to.extend(u32::try_from(bytes.len())?.to_be_bytes());
    to.extend(bytes);
    Ok(())
}

fn string(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(4 + bytes.len());
    append_string(&mut data, bytes)?;
    Ok(data)
}

async fn packet(mut output: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut length = [0; 4];
    output.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    ensure!(
        (1..=MAX_PACKET).contains(&length),
        "Invalid SFTP packet length"
    );
    let mut packet = vec![0; length];
    output.read_exact(&mut packet).await?;
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use std::io::{Seek, SeekFrom};

    use futures_lite::io::Cursor;
    use warpui::r#async::block_on;

    use super::*;

    fn replies(packets: &[Vec<u8>]) -> Cursor<Vec<u8>> {
        let mut bytes = vec![0, 0, 0, 5, 2, 0, 0, 0, 3];
        for packet in packets {
            bytes.extend(((packet.len() + 4) as u32).to_be_bytes());
            bytes.push(packet[0]);
            bytes.extend(ID);
            bytes.extend(&packet[1..]);
        }
        Cursor::new(bytes)
    }

    #[test]
    fn sftp_stat_sends_a_literal_path_and_requires_regular_file_metadata() {
        let path = "/project/a file ; ' #.txt";
        let attrs = |mode: u32| {
            let mut reply = vec![ATTRS, 0, 0, 0, 7];
            reply.extend([0; 16]); // Size, owner and group.
            reply.extend(mode.to_be_bytes());
            reply
        };
        for (reply, expected) in [
            (attrs(0o100644), Ok(FileKind::Regular)),
            (attrs(0o040755), Ok(FileKind::Other)),
            (vec![STATUS, 0, 0, 0, 2], Ok(FileKind::Missing)),
            (
                vec![STATUS, 0, 0, 0, 3],
                Err("Cannot check the path: permission denied."),
            ),
            (
                vec![ATTRS, 0, 0, 0, 0],
                Err("Cannot verify the remote path."),
            ),
        ] {
            let mut input = Cursor::new(Vec::new());
            let result = block_on(async {
                Client::connect(&mut input, replies(&[reply]))
                    .await?
                    .file_kind(path)
                    .await
            });
            assert_eq!(result.map_err(|err| file_check_error_message(&err)), expected);
            let request = input.into_inner();
            assert_eq!(request[13], STAT);
            assert_eq!(&request[22..], path.as_bytes());
        }
    }

    #[test]
    fn late_remote_conflicts_require_a_conflict_status_or_existing_destination() {
        for (packets, conflict, detail) in [
            (vec![vec![STATUS, 0, 0, 0, 11]], true, None),
            (
                vec![vec![STATUS, 0, 0, 0, 4], vec![ATTRS, 0, 0, 0, 0]],
                true,
                None,
            ),
            (
                vec![vec![STATUS, 0, 0, 0, 4], vec![STATUS, 0, 0, 0, 2]],
                false,
                None,
            ),
            (
                vec![vec![STATUS, 0, 0, 0, 4], vec![STATUS, 0, 0, 0, 3]],
                false,
                Some("Permission denied"),
            ),
        ] {
            let result = block_on(async {
                let mut client = Client::connect(Cursor::new(Vec::new()), replies(&packets)).await?;
                let mut paths = string(b"/temp")?;
                append_string(&mut paths, b"/target")?;
                let result = client.status(RENAME, &paths).await;
                client.check_destination_result("/target", result).await
            });
            let err = result.unwrap_err();
            assert_eq!(err.is::<DestinationExists>(), conflict, "{err:#}");
            if let Some(detail) = detail {
                assert!(format!("{err:#}").contains(detail));
            }
        }
    }

    #[test]
    fn upload_tree_includes_empty_folders_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("nested/empty")).unwrap();
        fs::write(root.join("nested/a file.bin"), [0u8; 9]).unwrap();
        let (_tx, cancel) = async_channel::bounded(1);
        let (entries, size) = scan_tree(root, &cancel).unwrap().unwrap();
        assert_eq!(size, 9);
        assert!(entries.iter().any(|entry| matches!(entry,
            TreeEntry::Directory(path) if path == Path::new("nested/empty")
        )));
        std::os::unix::fs::symlink("nested/a file.bin", root.join("alias")).unwrap();
        assert!(
            scan_tree(root, &cancel)
                .unwrap_err()
                .to_string()
                .contains("symbolic links")
        );
    }

    #[test]
    fn upload_tree_will_not_open_a_file_through_a_replaced_parent() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("file"), b"outside").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("subfolder")).unwrap();
        let root = File::open(dir.path()).unwrap();
        assert!(open_tree_file(&root, Path::new("subfolder/file")).is_err());
    }

    #[test]
    fn downloads_copy_binary_chunks_and_reject_premature_eof() {
        let bytes = (0..CHUNK + 97).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let mut packets = bytes
            .chunks(CHUNK)
            .map(|chunk| {
                let mut packet = vec![DATA];
                append_string(&mut packet, chunk).unwrap();
                packet
            })
            .collect::<Vec<_>>();
        packets.push(vec![STATUS, 0, 0, 0, 1]);
        let (events, _) = async_channel::bounded(1);
        for extra in [0, 1] {
            let mut file = tempfile::tempfile().unwrap();
            let mut progress = Reporter {
                events: &events,
                last: Instant::now(),
            };
            let result = block_on(async {
                Client::connect(Cursor::new(Vec::new()), replies(&packets))
                    .await?
                    .download(
                        b"handle",
                        &mut file,
                        bytes.len() as u64 + extra,
                        &mut progress,
                    )
                    .await
            });
            if extra == 0 {
                assert_eq!(result.unwrap(), bytes.len() as u64);
                file.seek(SeekFrom::Start(0)).unwrap();
                let mut copied = Vec::new();
                file.read_to_end(&mut copied).unwrap();
                assert_eq!(copied, bytes);
            } else {
                assert!(result.unwrap_err().to_string().contains("shrank"));
            }
        }
    }
}
