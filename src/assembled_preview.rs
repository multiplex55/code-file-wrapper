//! Byte-bounded preview of the shared export stream, with no publication.
use crate::{
    context::{Cancellation, RelativeKey},
    generation::{
        prepare_preview_plan, render_plan, verify_sources, PackageOptions, TagGenerationRequest,
    },
    publication::{Identity, PreviewBudget},
};
use sha2::{Digest, Sha256};
use std::io::{self, Write};

const CAP: usize = 1024 * 1024;
const PAGE: usize = 32 * 1024;

#[derive(Debug)]
pub(crate) struct Preview {
    pub pages: Vec<String>,
    pub total_bytes: usize,
    pub retained_bytes: usize,
    pub skipped: usize,
    pub groups: Vec<Vec<RelativeKey>>,
    pub hash: crate::publication::Fingerprint,
}

struct Prefix<'a>(Vec<u8>, Sha256, usize, &'a Cancellation);

impl Write for Prefix<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.2 = self.2.saturating_add(bytes.len());
        if self.2 > 64 * 1024 * 1024 {
            return Err(PreviewBudget::limit(
                "the 64 MiB rendered package work limit was reached",
            ));
        }
        self.0
            .extend_from_slice(&bytes[..bytes.len().min(CAP - self.0.len())]);
        for chunk in bytes.chunks(16 * 1024) {
            // write_all retries Interrupted, so return a terminal error here.
            self.3.check().map_err(io::Error::other)?;
            self.1.update(chunk);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn load(
    request: TagGenerationRequest,
    options: PackageOptions,
    root: Identity,
    cancel: &Cancellation,
) -> io::Result<Preview> {
    let plan = prepare_preview_plan(&request, cancel, root, options)?;
    let mut prefix = Prefix(Vec::new(), Sha256::new(), 0, cancel);
    let rendered = render_plan(&plan, &mut prefix, cancel, |_| {});
    cancel.check()?;
    let rendered = rendered?;
    verify_sources(&plan, &rendered, cancel)?;
    let text = match std::str::from_utf8(&prefix.0) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() && rendered.detail.package_bytes > CAP => {
            std::str::from_utf8(&prefix.0[..error.valid_up_to()]).map_err(io::Error::other)?
        }
        Err(error) => return Err(io::Error::other(error)),
    };
    let mut remaining = text;
    let mut pages = Vec::new();
    while !remaining.is_empty() {
        let mut end = remaining.len().min(PAGE);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        let (page, rest) = remaining.split_at(end);
        pages.push(page.to_owned());
        remaining = rest;
    }
    Ok(Preview {
        pages,
        total_bytes: rendered.detail.package_bytes,
        retained_bytes: text.len(),
        skipped: rendered.detail.selected
            - rendered.detail.files.len()
            - rendered.detail.aliases.len(),
        groups: rendered.detail.duplicate_groups,
        hash: prefix.1.finalize().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        context::{Coverage, Detail, Selection, SelectionPolicy},
        generation::generate_with_progress,
        project_summary::{CatalogFacts, Mode},
        publication::DirectoryChain,
    };
    use std::{fs, path::Path, sync::Arc};

    fn fixture(
        root: &Path,
        annotate: bool,
    ) -> io::Result<(TagGenerationRequest, PackageOptions, Identity)> {
        let output = root.join("out.txt");
        let request = TagGenerationRequest {
            root_dir: root.to_owned(),
            selection: SelectionPolicy::Explicit {
                files: vec![Selection {
                    key: RelativeKey::new(Path::new("large.txt"))?,
                    coverage: Coverage::Full,
                    detail: None,
                }],
                default_detail: Detail::Full,
                annotate_original_lines: annotate,
            },
            output_path: output.clone(),
            additional_commands: String::new(),
            preset_texts: vec![],
            composed_instructions: None,
            copy_to_clipboard: false,
            open_after: false,
        };
        let options = PackageOptions {
            ai_text_plan_complete: None,
            mode: Mode::Disabled,
            facts: Arc::new(CatalogFacts {
                rows: vec![],
                detection: Default::default(),
            }),
            detect_duplicates: true,
            omit_duplicates: false,
            representatives: Default::default(),
            require_representative_equivalence: false,
        };
        Ok((request, options, DirectoryChain::capture(root)?.leaf()))
    }

    #[test]
    fn ai_text_preview_export_and_cancelled_replacement_use_same_bytes() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let output = root.join("out.txt");
        fs::write(root.join("large.txt"), "café\r\n[End Source]\n[L3] data")?;
        let (request, mut options, identity) = fixture(&root, true)?;
        options.ai_text_plan_complete = Some(true);
        let cancel = Cancellation::default();
        let preview = load(request.clone(), options.clone(), identity, &cancel)?;
        assert!(!output.exists());
        generate_with_progress(
            request.clone(),
            &cancel,
            |_| {},
            Some(identity),
            Some(options.clone()),
            || {},
        )?;
        let bytes = fs::read(&output)?;
        assert_eq!(preview.pages.concat().as_bytes(), bytes);
        assert!(crate::file_ops::replaceable_wrapper(&bytes));
        assert_eq!(
            generate_with_progress(
                request,
                &cancel,
                |progress| {
                    if matches!(progress, crate::context::Progress::Publishing) {
                        cancel.cancel();
                    }
                },
                Some(identity),
                Some(options),
                || {},
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::Interrupted,
        );
        assert_eq!(fs::read(output)?, bytes);
        Ok(())
    }

    #[test]
    fn capped_unicode_pages_are_exact_export_prefix_and_do_not_publish() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let output = root.join("out.txt");
        fs::write(root.join("large.txt"), "é漢z\n".repeat(CAP / 4))?;
        let (request, options, identity) = fixture(&root, false)?;
        let cancel = Cancellation::default();
        let preview = load(request.clone(), options.clone(), identity, &cancel)?;
        assert!(!output.exists());
        assert_eq!(fs::read_dir(&root)?.count(), 1);
        assert!(preview.retained_bytes <= CAP && preview.retained_bytes >= CAP - 3);
        assert!(preview.pages.iter().all(|page| page.len() <= PAGE));
        let result = generate_with_progress(
            request,
            &cancel,
            |_| {},
            Some(identity),
            Some(options),
            || {},
        )?;
        let export = fs::read(output)?;
        assert_eq!(result.detail.package_bytes, export.len());
        assert_eq!(preview.total_bytes, export.len());
        assert_eq!(
            preview.pages.concat().as_bytes(),
            &export[..preview.retained_bytes]
        );
        Ok(())
    }

    #[test]
    fn composed_instruction_override_is_exact_in_preview_and_repeated_export() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path().join("project");
        fs::create_dir(&project)?;
        let root = project.canonicalize()?;
        fs::write(root.join("large.txt"), "source body")?;
        let output = dir.path().join("out.txt");
        let (mut request, options, identity) = fixture(&root, false)?;
        request.output_path = output.clone();
        let instructions = "  final composition starts and ends with spaces  \nsecond line ";
        request.composed_instructions = Some(instructions.into());

        let preview = load(
            request.clone(),
            options.clone(),
            identity,
            &Cancellation::default(),
        )?;
        let first_result = generate_with_progress(
            request.clone(),
            &Cancellation::default(),
            |_| {},
            Some(identity),
            Some(options.clone()),
            || {},
        )?;
        let first = fs::read(&output)?;
        assert_eq!(preview.pages.concat().as_bytes(), first.as_slice());
        let preview_text = preview.pages.concat();
        assert_eq!(preview_text.matches(instructions).count(), 1);
        assert_eq!(first_result.detail.package_hash, preview.hash);

        generate_with_progress(
            request,
            &Cancellation::default(),
            |_| {},
            Some(identity),
            Some(options),
            || {},
        )?;
        assert_eq!(fs::read(output)?, first);
        Ok(())
    }

    #[test]
    fn preview_refuses_large_input_without_shortening_export() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        fs::write(
            root.join("large.txt"),
            vec![b'x'; PreviewBudget::PER_FILE + 1],
        )?;
        let (request, options, identity) = fixture(&root, false)?;
        let cancel = Cancellation::default();
        let error = load(request.clone(), options.clone(), identity, &cancel).unwrap_err();
        assert!(error
            .to_string()
            .contains("Exact package preview unavailable"));
        assert!(!request.output_path.exists());
        let export = generate_with_progress(
            request,
            &cancel,
            |_| {},
            Some(identity),
            Some(options),
            || {},
        )?;
        assert!(export.detail.package_bytes > PreviewBudget::PER_FILE);
        Ok(())
    }

    #[test]
    fn preview_refuses_expanded_annotation_work_before_materializing_body() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        fs::write(root.join("large.txt"), "\n".repeat(750_000))?;
        let (request, options, identity) = fixture(&root, true)?;
        let error = load(request, options, identity, &Cancellation::default()).unwrap_err();
        assert!(error.to_string().contains("rendered representation"));
        assert_eq!(fs::read_dir(root)?.count(), 1);
        Ok(())
    }

    #[test]
    fn aggregate_preview_budget_includes_source_revalidation() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let (mut request, mut options, identity) = fixture(&root, false)?;
        options.detect_duplicates = false;
        let SelectionPolicy::Explicit { files, .. } = &mut request.selection else {
            unreachable!()
        };
        files.clear();
        let contents = vec![b'x'; 3 * 1024 * 1024];
        for i in 0..6 {
            let name = format!("source{i}.txt");
            fs::write(root.join(&name), &contents)?;
            files.push(Selection {
                key: RelativeKey::new(Path::new(&name))?,
                coverage: Coverage::Full,
                detail: None,
            });
        }
        let error = load(request, options, identity, &Cancellation::default()).unwrap_err();
        assert!(error
            .to_string()
            .contains("32 MiB aggregate input work limit"));
        assert_eq!(fs::read_dir(root)?.count(), 6);
        Ok(())
    }

    #[test]
    fn cancellation_stops_in_between_source_read_chunks() {
        struct CancelsOnRead<'a>(&'a Cancellation, usize);
        impl io::Read for CancelsOnRead<'_> {
            fn read(&mut self, chunk: &mut [u8]) -> io::Result<usize> {
                self.1 += 1;
                if self.1 == 2 {
                    self.0.cancel();
                }
                chunk.fill(b'x');
                Ok(chunk.len())
            }
        }
        let cancel = Cancellation::default();
        let mut input = CancelsOnRead(&cancel, 0);
        let mut bytes = 0;
        let error = crate::publication::read_chunks(
            &mut input,
            &cancel,
            Some(&PreviewBudget::new()),
            |data| bytes += data.len(),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(input.1, 2);
        assert!(bytes <= 2 * 16 * 1024);
    }
}
