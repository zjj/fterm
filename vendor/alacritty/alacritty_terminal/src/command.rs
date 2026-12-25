use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicI16, Ordering};

use vte::ansi;
use vte::{Parser, Perform};

use crate::Term;
use crate::event::EventListener;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandStatus {
    Waiting,
    Running,
    Unknown,
    Exited(u8),
}

#[derive(Clone, Debug)]
pub(crate) struct Marker(Arc<AtomicI16>);

impl Eq for Marker {}
impl PartialEq for Marker {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Marker {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicI16::new(-1)))
    }

    pub(crate) fn status(&self) -> Option<CommandStatus> {
        match self.0.load(Ordering::Relaxed) {
            -1 => Some(CommandStatus::Waiting),
            -2 => Some(CommandStatus::Running),
            -3 => Some(CommandStatus::Unknown),
            n => u8::try_from(n).ok().map(CommandStatus::Exited),
        }
    }

    pub(crate) fn set(&self, status: Option<CommandStatus>) {
        self.0.store(
            match status {
                Some(CommandStatus::Waiting) => -1,
                Some(CommandStatus::Running) => -2,
                Some(CommandStatus::Unknown) => -3,
                Some(CommandStatus::Exited(code)) => i16::from(code),
                None => -4,
            },
            Ordering::Relaxed,
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Boundary {
    Prompt,
    Start,
    Finish(Option<u8>),
}

#[derive(Default)]
struct Observer(Option<Boundary>);

impl Perform for Observer {
    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        self.0 = match params {
            [b"133", b"A", ..] => Some(Boundary::Prompt),
            [b"133", b"C", ..] => Some(Boundary::Start),
            [b"133", b"D", rest @ ..] => {
                let code = rest.first().and_then(|code| {
                    if code.is_empty() || !code.iter().all(u8::is_ascii_digit) {
                        return None;
                    }
                    std::str::from_utf8(code).ok()?.parse().ok()
                });
                Some(Boundary::Finish(code))
            }
            _ => None,
        };
    }

    fn terminated(&self) -> bool {
        self.0.is_some()
    }
}

/// VTE's ANSI handler does not expose OSC 133. Observe it with VTE's tokenizer and
/// advance the ordinary processor up to each boundary before reading its cursor.
#[derive(Default)]
pub struct Processor {
    ansi: ansi::Processor,
    observer: Parser,
    pending_st: Option<Boundary>,
}

impl Processor {
    pub fn advance<T: EventListener>(&mut self, term: &mut Term<T>, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if let Some(boundary) = self.pending_st.take()
                && bytes[0] == b'\\'
            {
                self.apply(term, boundary);
            }
            let mut observer = Observer::default();
            let end = self.observer.advance_until_terminated(&mut observer, bytes);
            self.ansi.advance(term, &bytes[..end]);
            if let Some(boundary) = observer.0 {
                match bytes[end - 1] {
                    b'\x07' => self.apply(term, boundary),
                    b'\x1b' => self.pending_st = Some(boundary),
                    _ => (),
                }
            }
            bytes = &bytes[end..];
        }
    }

    fn apply<T: EventListener>(&self, term: &mut Term<T>, boundary: Boundary) {
        if self.ansi.sync_timeout().sync_timeout().is_none() {
            term.command_boundary(boundary);
        } else {
            // The cursor doesn't represent this part of synchronized output yet.
            term.abandon_command();
        }
    }
}

impl Deref for Processor {
    type Target = ansi::Processor;

    fn deref(&self) -> &Self::Target {
        &self.ansi
    }
}

impl DerefMut for Processor {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.ansi
    }
}
