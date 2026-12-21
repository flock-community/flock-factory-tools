//! The product's add-ons (Open Factory Profile §9) as a run sees them: what `run start` keeps,
//! what the run reads back, and what a run may change under the add-on folder.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use profile::addons::{self, Kind, Status};
use profile::{Addon, Break, CODEOWNERS, Factory};

use crate::error::Error;
use crate::seam::{SeamResult, Workspace};
use crate::state::RunState;

/// The add-on folder of `factory` read from `files` (a path from the repository root and its
/// bytes; the `CODEOWNERS` file that counts among them) by every rule of profile §9: the files
/// of the accepted add-ons, or every break.
pub fn accepted_addons(
    factory: &Factory,
    files: &[(String, Vec<u8>)],
) -> Result<Vec<(String, Vec<u8>)>, Vec<Break>> {
    let found = addons::read(factory, files, codeowners(files).as_deref())?;
    Ok(files
        .iter()
        .filter(|(path, _)| {
            found
                .iter()
                .any(|addon| &addon.path == path && addon.status == Status::Accepted)
        })
        .cloned()
        .collect())
}

/// The text of the first `CODEOWNERS` GitHub would find among `files`.
fn codeowners(files: &[(String, Vec<u8>)]) -> Option<String> {
    CODEOWNERS.iter().find_map(|location| {
        files
            .iter()
            .find(|(path, _)| path == location)
            .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
    })
}

/// The add-ons a run keeps in `dir` (its `addons/`): none when it has no such folder, as a run
/// created before runs kept them.
pub fn kept_addons(factory: &Factory, dir: &Path) -> Result<Vec<Addon>, Error> {
    let mut files = Vec::new();
    if dir.is_dir() {
        collect(dir, "", &mut files)?;
    }
    addons::read_kept(factory, &files).map_err(|breaks| Error::Corrupt {
        path: dir.to_path_buf(),
        message: breaks
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "),
    })
}

fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) -> Result<(), Error> {
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { path, source }
    };
    for entry in fs::read_dir(dir).map_err(io(dir))? {
        let entry = entry.map_err(io(dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        if path.is_dir() {
            collect(&path, &relative, files)?;
        } else {
            files.push((relative, fs::read(&path).map_err(io(&path))?));
        }
    }
    Ok(())
}

/// What a lesson file a run proposes must look like, for the failure that names a break.
pub(crate) fn lesson_shape(factory: &Factory, state: &RunState) -> String {
    let root = factory.addons.as_deref().unwrap_or_default();
    let ticket = match &state.ticket {
        Some(ticket) => format!("\nticket: {ticket}"),
        None => String::new(),
    };
    format!(
        "Under `{root}/` a run may only add new lesson files, each in a place \
         (`{root}/roles/<role>/`, `{root}/workers/<worker>/` or `{root}/stages/<stage>/`), named \
         `lesson-<number>-<name>.md` with a number no lesson of that place has used, and \
         holding:\n\n    ---\n    status: proposed\n    run: {}{}\n    ---\n    One short \
         instruction.\n\n    One or two sentences of why.\n\nAt most {} characters after the \
         header. Leave every other file there as it is.",
        state.id,
        ticket.replace('\n', "\n    "),
        addons::TEXT_CAP,
    )
}

/// Profile §9: under the add-on folder a run may only add proposed lessons of its own, and the
/// folder with them must keep every rule. Each break of the changed paths, as `path: rule`.
pub(crate) fn proposal_breaks(
    factory: &Factory,
    state: &RunState,
    changes: &[String],
    workspace: &dyn Workspace,
) -> SeamResult<Vec<String>> {
    let Some(root) = factory.addons.as_deref() else {
        return Ok(Vec::new());
    };
    let prefix = format!("{root}/");
    let changed: Vec<&String> = changes.iter().filter(|p| p.starts_with(&prefix)).collect();
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let base = state.base.clone().unwrap_or_default();
    let mut files = workspace.files(root)?;
    for location in CODEOWNERS {
        files.extend(workspace.files(location)?);
    }
    let mut breaks = BTreeSet::new();
    let mut found = |path: &str, rule: String| {
        breaks.insert(Break {
            path: path.to_string(),
            rule,
        });
    };
    for path in &changed {
        if workspace.in_commit(&base, path)? {
            found(
                path,
                "the run started with this file: a run may not change, retire or delete an add-on"
                    .into(),
            );
            continue;
        }
        // Added and removed again: nothing changed.
        let Some((_, bytes)) = files.iter().find(|(p, _)| p == *path) else {
            continue;
        };
        let addon = match addons::file(factory, path, bytes) {
            Ok(Some(addon)) => addon,
            Ok(None) => {
                found(
                    path,
                    "a person's file: a run may only add lesson files".into(),
                );
                continue;
            }
            Err(file_breaks) => {
                for b in file_breaks {
                    found(&b.path, b.rule);
                }
                continue;
            }
        };
        if addon.kind != Kind::Lesson {
            found(
                path,
                format!(
                    "a {} is a person's to write: a run may only propose a lesson",
                    addon.kind.word()
                ),
            );
        }
        if addon.status != Status::Proposed {
            found(
                path,
                "a run proposes a lesson with `status: proposed`; a person or the eval accepts it"
                    .into(),
            );
        }
        if addon.kind == Kind::Lesson && addon.run.as_deref() != Some(state.id.as_str()) {
            found(path, format!("`run` must be this run's id, `{}`", state.id));
        }
        if addon.kind == Kind::Lesson && addon.ticket != state.ticket {
            found(
                path,
                match &state.ticket {
                    Some(ticket) => format!("`ticket` must be this run's ticket, `{ticket}`"),
                    None => "this run has no ticket, so the lesson has no `ticket`".into(),
                },
            );
        }
    }
    if let Err(folder) = addons::read(factory, &files, codeowners(&files).as_deref()) {
        for b in folder {
            let concerns = changed
                .iter()
                .any(|p| **p == b.path || p.starts_with(&format!("{}/", b.path)));
            if concerns {
                found(&b.path, b.rule);
            }
        }
    }
    Ok(breaks.iter().map(ToString::to_string).collect())
}
