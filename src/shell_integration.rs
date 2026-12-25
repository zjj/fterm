use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use tempfile::TempDir;

#[derive(Default)]
pub(super) struct Integration(Option<TempDir>);

impl Integration {
    pub fn environment(&mut self, shell: &str) -> Result<BTreeMap<String, String>> {
        let env = match Path::new(shell).file_name().and_then(|name| name.to_str()) {
            Some("bash") => bash_environment(),
            Some("zsh") => self.zsh_environment()?,
            _ => BTreeMap::new(),
        };
        Ok(env)
    }

    fn zsh_environment(&mut self) -> Result<BTreeMap<String, String>> {
        if self.0.is_none() {
            let directory = tempfile::Builder::new().prefix("fterm-shell-").tempdir()?;
            for (file, contents) in [
                ("zsh.sh", include_str!("../assets/shell-integration/zsh.sh")),
                (
                    ".zshenv",
                    include_str!("../assets/shell-integration/zshenv"),
                ),
            ] {
                fs::write(directory.path().join(file), contents)
                    .with_context(|| format!("Cannot write shell integration file {file}"))?;
            }
            self.0 = Some(directory);
        }
        let path = self
            .0
            .as_ref()
            .unwrap()
            .path()
            .to_str()
            .context("Non-UTF-8 shell integration path")?;
        let mut env = BTreeMap::new();
        if let Some(directory) = std::env::var_os("ZDOTDIR") {
            env.insert(
                "FTERM_USER_ZDOTDIR".into(),
                directory.into_string().ok().context("Non-UTF-8 ZDOTDIR")?,
            );
        }
        env.insert("ZDOTDIR".into(), path.into());
        Ok(env)
    }
}

fn bash_environment() -> BTreeMap<String, String> {
    let script = include_str!("../assets/shell-integration/bash.sh");
    let previous = std::env::var("PROMPT_COMMAND").unwrap_or_default();
    BTreeMap::from([(
        "PROMPT_COMMAND".into(),
        format!(
            "__fterm_capture=$?; if [[ -z ${{__fterm_installed-}} ]]; then\n\
             __fterm_bootstrap=1\n{script}\nunset __fterm_bootstrap\nfi\n\
             __fterm_finish \"$__fterm_capture\"\n{previous}\n__fterm_prompt"
        ),
    )])
}
