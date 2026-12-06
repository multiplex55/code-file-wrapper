//! Read original bytes through the same pinned directory chain used by preview.
use crate::{
    catalog::{Artifacts, Entry, ResolvedRoot},
    catalog_policy::protected,
    context::Cancellation,
    file_ops::{is_git_component, verified_wrapper, FOOTER},
    publication::{inspect, DirectoryChain},
};
use std::{
    fmt,
    io::{self, Error, ErrorKind, Read, Seek, SeekFrom},
    path::Path,
};

pub(crate) const DEFAULT_SOURCE_BYTES: usize = 256 * 1024;
const WRAPPER_TAIL_BYTES: usize = 8192;

pub(crate) struct Source {
    pub bytes: Vec<u8>,
    pub size: u64,
    pub truncated: bool,
    pub read_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MutationPhase {
    SinceDiscovery,
    WhileReading,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceMutation {
    pub key: crate::context::RelativeKey,
    pub phase: MutationPhase,
}

impl fmt::Display for SourceMutation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let phase = match self.phase {
            MutationPhase::SinceDiscovery => "changed since discovery",
            MutationPhase::WhileReading => "changed while being read",
        };
        write!(
            f,
            "source {:?} {phase}; refresh and retry",
            self.key.as_path()
        )
    }
}

#[derive(Debug)]
pub(crate) enum ReadError {
    SourceChanged(SourceMutation),
    Io(io::Error),
}

impl From<io::Error> for ReadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ReadError> for io::Error {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::SourceChanged(mutation) => io::Error::other(mutation.to_string()),
            ReadError::Io(error) => error,
        }
    }
}

pub(crate) struct Guard<'a> {
    root: &'a Path,
    chain: DirectoryChain,
}

impl<'a> Guard<'a> {
    pub fn capture(root: &'a ResolvedRoot, cancel: &Cancellation) -> io::Result<Self> {
        cancel.check()?;
        let chain = DirectoryChain::capture(&root.path)?;
        if chain.leaf() != root.identity {
            return Err(Error::other("project directory changed; reload and retry"));
        }
        Ok(Self {
            root: &root.path,
            chain,
        })
    }

    /// Metadata search reads a two-byte wrapper probe and reads more only for
    /// potential legacy wrappers. Beyond the full-read bound, only a footer in the
    /// last 8 KiB can flag an unknown wrapper. Long trailing instructions can
    /// hide it from this probe; known artifacts are always blocked separately.
    pub fn read(
        &self,
        entry: &Entry,
        limit: usize,
        content: bool,
        artifacts: Option<&Artifacts>,
        cancel: &Cancellation,
    ) -> Result<Source, ReadError> {
        cancel.check()?;
        let path = entry.key.as_path();
        if artifacts.is_some()
            && (path.ancestors().any(protected) || path.components().any(is_git_component))
        {
            return Err(Error::new(ErrorKind::PermissionDenied, "protected source").into());
        }
        let mut file = match self.chain.open_source(self.root, &entry.key) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(ReadError::SourceChanged(SourceMutation {
                    key: entry.key.clone(),
                    phase: MutationPhase::SinceDiscovery,
                }));
            }
            Err(error) => return Err(error.into()),
        };
        let before = inspect(&file)?;
        if artifacts.is_some_and(|guard| guard.blocks(&self.root.join(path), before.identity)) {
            return Err(Error::new(ErrorKind::PermissionDenied, "artifact alias").into());
        }
        if artifacts.is_some() && before.links != 1 {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "hard-linked source cannot be verified free of protected or artifact aliases",
            )
            .into());
        }
        let metadata = file.metadata()?;
        let size = metadata.len();
        if entry.identity.is_some_and(|id| id != before.identity)
            || entry.bytes.is_some_and(|bytes| bytes != size)
            || entry
                .modified
                .is_some_and(|time| metadata.modified().ok() != Some(time))
        {
            return Err(ReadError::SourceChanged(SourceMutation {
                key: entry.key.clone(),
                phase: MutationPhase::SinceDiscovery,
            }));
        }
        let mut bytes = Vec::new();
        let mut read_bytes = 0;
        let mut truncated = false;
        let mut possible_wrapper = false;
        let mut enhanced_artifact = false;
        if artifacts.is_some()
            && (!content || size > limit as u64)
            && size >= crate::ai_text::MARKER.len() as u64
        {
            let mut head = [0; 2];
            file.read_exact(&mut head)?;
            read_bytes += head.len();
            if head == *b"[C" {
                let mut marker = [0; crate::ai_text::MARKER.len()];
                marker[..2].copy_from_slice(&head);
                file.read_exact(&mut marker[2..])?;
                read_bytes += marker.len() - 2;
                enhanced_artifact = marker == *crate::ai_text::MARKER.as_bytes();
            }
            possible_wrapper = !content
                && size >= FOOTER.len() as u64
                && (head == *b"* " || (head[0] == b'<' && !matches!(head[1], b'!' | b'?')));
            if possible_wrapper && size > limit as u64 {
                cancel.check()?;
                let mut tail = [0; WRAPPER_TAIL_BYTES];
                let len = size.min(WRAPPER_TAIL_BYTES as u64) as usize;
                file.seek(SeekFrom::Start(size - len as u64))?;
                file.read_exact(&mut tail[..len])?;
                read_bytes += len;
                possible_wrapper = tail[..len]
                    .windows(FOOTER.len())
                    .any(|window| window == FOOTER.as_bytes());
            }
            if possible_wrapper {
                bytes.extend_from_slice(&head);
            }
        }
        if !enhanced_artifact && (content || possible_wrapper) {
            truncated = size > limit as u64;
            if !truncated || artifacts.is_none() {
                let mut buffer = [0; 16 * 1024];
                let mut reader = (&mut file).take((limit + 1 - bytes.len()) as u64);
                loop {
                    cancel.check()?;
                    let count = reader.read(&mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    read_bytes += count;
                    bytes.extend_from_slice(&buffer[..count]);
                }
                truncated |= bytes.len() > limit;
                if artifacts.is_some() && !truncated && bytes.len() as u64 != size {
                    return Err(ReadError::SourceChanged(SourceMutation {
                        key: entry.key.clone(),
                        phase: MutationPhase::WhileReading,
                    }));
                }
                bytes.truncate(limit);
            }
        }
        cancel.check()?;
        let after = inspect(&file)?;
        if after != before {
            return Err(ReadError::SourceChanged(SourceMutation {
                key: entry.key.clone(),
                phase: MutationPhase::WhileReading,
            }));
        }
        let reopened = match self.chain.open_source(self.root, &entry.key) {
            Ok(reopened) => inspect(&reopened)?,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(ReadError::SourceChanged(SourceMutation {
                    key: entry.key.clone(),
                    phase: MutationPhase::WhileReading,
                }));
            }
            Err(error) => return Err(error.into()),
        };
        if reopened != before {
            return Err(ReadError::SourceChanged(SourceMutation {
                key: entry.key.clone(),
                phase: MutationPhase::WhileReading,
            }));
        }
        self.chain.check()?;
        if enhanced_artifact || (artifacts.is_some() && !truncated && verified_wrapper(&bytes)) {
            return Err(Error::new(ErrorKind::PermissionDenied, "wrapper artifact").into());
        }
        if !content {
            bytes.clear();
        }
        Ok(Source {
            bytes,
            size,
            truncated,
            read_bytes,
        })
    }
}
