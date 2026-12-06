//! Short-lived, single-flight GUI work with one coalesced progress snapshot.
use crate::{
    catalog::ResolvedRoot,
    context::{Cancellation, Progress, RelativeKey},
    file_ops::{is_link, source_path},
    generation::{generate_with_progress, GenerationSummary, PackageOptions, TagGenerationRequest},
    preferences::same_path,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
};

pub(crate) struct Job<T> {
    pub cancel: Cancellation,
    output: mpsc::Receiver<T>,
    thread: Option<JoinHandle<()>>,
}

struct WakeOnExit(Arc<dyn Fn() + Send + Sync>);

impl Drop for WakeOnExit {
    fn drop(&mut self) {
        (self.0)();
    }
}

impl<T: Send + 'static> Job<T> {
    pub fn start(
        wake: Arc<dyn Fn() + Send + Sync>,
        task: impl FnOnce(&Cancellation) -> T + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, output) = mpsc::sync_channel(1);
        let cancel = Cancellation::default();
        let token = cancel.clone();
        let thread = thread::Builder::new()
            .name("context-gui-job".into())
            .spawn(move || {
                let _wake = WakeOnExit(wake);
                // Drop the sender before waking, including on unexpected panic.
                let tx = tx;
                let _ = tx.send(task(&token));
            })?;
        Ok(Self {
            cancel,
            output,
            thread: Some(thread),
        })
    }

    pub fn poll(&self) -> Option<io::Result<T>> {
        match self.output.try_recv() {
            Ok(value) => Some(Ok(value)),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(io::Error::other("Background job stopped unexpectedly")))
            }
        }
    }

    /// Used only for generation at shutdown; let RAII temporary cleanup finish.
    pub fn join(&mut self) {
        self.cancel.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ExportStage {
    Preparing,
    Engine(Progress),
    Copying,
}

pub(crate) struct ExportJob {
    pub id: u64,
    pub draft: u64,
    pub work: Job<io::Result<GenerationSummary>>,
    pub stage: Arc<Mutex<ExportStage>>,
}

impl ExportJob {
    pub fn start(
        id: u64,
        draft: u64,
        root: &ResolvedRoot,
        request: TagGenerationRequest,
        package: PackageOptions,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let stage = Arc::new(Mutex::new(ExportStage::Preparing));
        let current = stage.clone();
        let repaint = wake.clone();
        let identity = root.identity;
        let work = Job::start(wake, move |cancel| {
            let update = |next| {
                *current.lock().unwrap() = next;
                repaint();
            };
            generate_with_progress(
                request,
                cancel,
                |p| update(ExportStage::Engine(p)),
                Some(identity),
                Some(package),
                || update(ExportStage::Copying),
            )
        })?;
        Ok(Self {
            id,
            draft,
            work,
            stage,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResultAction {
    OpenFile,
    OpenFolder,
    CopyContents,
    CopyPath,
}

impl ResultAction {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::OpenFile => "Open file",
            Self::OpenFolder => "Open containing folder",
            Self::CopyContents => "Copy contents",
            Self::CopyPath => "Copy path",
        }
    }
}

pub(crate) struct ResultActionJob {
    pub action: ResultAction,
    pub path: PathBuf,
    pub work: Job<io::Result<String>>,
}

impl ResultActionJob {
    pub fn start(
        action: ResultAction,
        path: PathBuf,
        published_artifact: Option<crate::publication::PublishedArtifact>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let target_path = path.clone();
        let work = Job::start(wake, move |cancel| {
            cancel.check()?;
            match action {
                ResultAction::CopyContents => {
                    crate::utils::copy_artifact_to_clipboard(
                        &target_path,
                        crate::utils::ArtifactClipboardKind::Contents,
                        published_artifact.as_ref(),
                        cancel,
                    )?;
                    Ok("Output contents copied.".into())
                }
                ResultAction::CopyPath => {
                    crate::utils::copy_artifact_to_clipboard(
                        &target_path,
                        crate::utils::ArtifactClipboardKind::AbsolutePath,
                        published_artifact.as_ref(),
                        cancel,
                    )?;
                    Ok("Absolute output path copied as plain text.".into())
                }
                ResultAction::OpenFile => {
                    crate::utils::open_file_with_default(
                        &target_path,
                        published_artifact.as_ref(),
                        cancel,
                    )?;
                    Ok("Output file open request accepted.".into())
                }
                ResultAction::OpenFolder => {
                    let outcome = crate::utils::reveal_artifact_with_default(
                        &target_path,
                        published_artifact.as_ref(),
                        cancel,
                    )?;
                    Ok(match outcome {
                        crate::utils::RevealOutcome::SelectedInExplorer => {
                            "Output file selection request launched in Explorer.".into()
                        }
                        crate::utils::RevealOutcome::OpenedFolder {
                            artifact_missing: true,
                            ..
                        } => "Output file is missing; containing-folder open request accepted."
                            .into(),
                        crate::utils::RevealOutcome::OpenedFolder {
                            selection_error: Some(error),
                            ..
                        } => format!(
                            "Explorer selection was unavailable; containing-folder open request accepted: {error}"
                        ),
                        crate::utils::RevealOutcome::OpenedFolder {
                            artifact_missing: false,
                            selection_error: None,
                        } => "Containing-folder open request accepted.".into(),
                    })
                }
            }
        })?;
        Ok(Self { action, path, work })
    }
}

pub(crate) enum DropInput {
    Folder(PathBuf),
    Files {
        root: PathBuf,
        keys: Vec<RelativeKey>,
        new_project: bool,
    },
}

fn has_project_marker(directory: &Path, cancel: &Cancellation) -> io::Result<bool> {
    for marker in [
        ".git",
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
        ".cfwignore",
    ] {
        cancel.check()?;
        match fs::symlink_metadata(directory.join(marker)) {
            Ok(_) => return Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

/// Fail the entire drop rather than admitting only part of an ambiguous group.
pub(crate) fn resolve_drop(
    paths: Vec<PathBuf>,
    active: Option<&ResolvedRoot>,
    cancel: &Cancellation,
) -> io::Result<DropInput> {
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
    let mut files = Vec::new();
    let single = paths.len() == 1;
    for path in paths {
        cancel.check()?;
        let metadata = fs::symlink_metadata(&path)?;
        if is_link(&metadata) {
            return Err(invalid("Linked drop inputs are not accepted"));
        }
        if metadata.is_dir() && single {
            return Ok(DropInput::Folder(path));
        }
        if !metadata.is_file() {
            return Err(invalid(
                "Drop one folder or a set of files, not mixed inputs",
            ));
        }
        files.push((path.canonicalize()?, path));
    }
    let (first, _) = files
        .first()
        .ok_or_else(|| invalid("Drop contains no readable paths"))?;
    let root = match active {
        Some(active) => active.path.clone(),
        None => first
            .ancestors()
            .skip(1)
            .find(|candidate| files.iter().all(|(file, _)| file.starts_with(candidate)))
            .filter(|candidate| candidate.parent().is_some())
            .ok_or_else(|| invalid("Dropped files do not share a project directory"))?
            .to_owned(),
    };
    let mut keys = Vec::with_capacity(files.len());
    let mut checked_dirs = std::collections::BTreeSet::new();
    let mut has_loose_file = false;
    for (file, original) in files {
        cancel.check()?;
        // Check original directory components too. Canonicalizing alone would
        // hide a link into the project (or a dropped alias from outside it).
        let original_parent = original
            .parent()
            .ok_or_else(|| invalid("Drop has no parent"))?;
        let original_chain = crate::publication::DirectoryChain::capture(original_parent)?;
        original_chain.check()?;
        let relative = file.strip_prefix(&root).map_err(|_| {
            invalid("Dropped files are outside the current project; load their folder first")
        })?;
        let key = RelativeKey::new(relative)?;
        if !same_path(&source_path(&root, &key)?, &file)
            || !same_path(
                Path::new(original.file_name().unwrap()),
                Path::new(file.file_name().unwrap()),
            )
        {
            return Err(invalid(
                "Dropped file does not resolve to an admitted native path",
            ));
        }
        if active.is_none() {
            has_loose_file |= file.parent() == Some(root.as_path());
            // Since `root` is the nearest common ancestor, a marker below it
            // puts this file inside a project not shared by the whole drop.
            for directory in file.ancestors().skip(1).take_while(|p| *p != root) {
                if checked_dirs.insert(directory.to_owned())
                    && has_project_marker(directory, cancel)?
                {
                    return Err(invalid("Dropped files cross a nested project boundary; load the intended project first"));
                }
            }
        }
        keys.push(key);
    }
    if active.is_none() && !has_loose_file && !has_project_marker(&root, cancel)? {
        return Err(invalid(
            "Dropped files span multiple folders; load their project first",
        ));
    }
    Ok(DropInput::Files {
        root,
        keys,
        new_project: active.is_none(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loose_file_and_outer_marker_do_not_merge_nested_projects() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let left = root.join("one/src");
        let right = root.join("two/src");
        fs::create_dir_all(&left)?;
        fs::create_dir_all(&right)?;
        let paths = vec![root.join("loose.rs"), left.join("a.rs"), right.join("b.rs")];
        for path in &paths {
            fs::write(path, "synthetic")?;
        }
        fs::write(root.join("one/Cargo.toml"), "[workspace]")?;
        fs::write(root.join("two/package.json"), "{}")?;
        let cancel = Cancellation::default();
        for outer_marker in [false, true] {
            if outer_marker {
                fs::write(root.join(".cfwignore"), "")?;
            }
            match resolve_drop(paths.clone(), None, &cancel) {
                Err(err) => assert!(err.to_string().contains("nested project boundary"), "{err}"),
                Ok(_) => panic!("unrelated project files were accepted"),
            }
        }
        fs::remove_file(root.join("one/Cargo.toml"))?;
        fs::remove_file(root.join("two/package.json"))?;
        let DropInput::Files {
            root: resolved,
            keys,
            new_project: true,
        } = resolve_drop(paths, None, &cancel)?
        else {
            panic!("ordinary subfolders in one project should be accepted");
        };
        assert_eq!(resolved, root.canonicalize()?);
        assert_eq!(keys.len(), 3);
        Ok(())
    }
}
