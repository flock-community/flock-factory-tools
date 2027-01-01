//! The product repository and the run's worktree, through the `git` program.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::process::unlocated;
use crate::seam::{ChangedFile, Review, SeamResult, Workspace};

/// What `.git/info/exclude` gets, so the run directory never shows up as a change.
const EXCLUDE: &str = ".factory/";

pub(crate) fn git(dir: &Path, args: &[&str]) -> SeamResult<String> {
    let output = unlocated(Command::new("git").arg("-C").arg(dir).args(args))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            format!("cannot run `git` ({error}); install git or put it on the PATH")
        })?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("git {} failed: {detail}", args.join(" ")).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The main checkout of the repository that holds `dir`, where `.factory/` lives; also from
/// inside a run's worktree.
pub fn product_repo(dir: &Path) -> SeamResult<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"]).map_err(|error| {
        format!(
            "{} is not in a git repository with a working tree; run this in the product repository ({error})",
            dir.display()
        )
    })?;
    // The first entry is the main worktree, also with a separate git dir.
    let list = git(dir, &["worktree", "list", "--porcelain"])?;
    let mut lines = list.lines();
    let main = lines.next().and_then(|line| line.strip_prefix("worktree "));
    let bare = lines
        .take_while(|line| !line.is_empty())
        .any(|l| l == "bare");
    match main {
        Some(path) if !bare => Ok(PathBuf::from(path)),
        _ => Err(format!("{} belongs to a bare repository", dir.display()).into()),
    }
}

/// What to tell a person who stands in another worktree than the main checkout: everything here
/// starts from that one's commit and not from theirs.
pub fn other_checkout(dir: &Path) -> SeamResult<Option<String>> {
    let repo = product_repo(dir)?;
    let here = git(dir, &["rev-parse", "--show-toplevel"])?;
    if PathBuf::from(here.trim()).canonicalize()? == repo.canonicalize()? {
        return Ok(None);
    }
    let at = git(&repo, &["log", "-1", "--format=%h %s"])?;
    Ok(Some(format!(
        "this is another worktree: a run starts from the main checkout {}, at {}",
        repo.display(),
        at.trim()
    )))
}

/// Adds `.factory/` to the repository's `info/exclude`, once.
pub fn exclude_run_directory(repo: &Path) -> SeamResult<()> {
    let path = git(repo, &["rev-parse", "--git-path", "info/exclude"])?;
    let path = repo.join(path.trim());
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    };
    let listed = |line: &str| matches!(line.trim(), ".factory/" | "/.factory/" | ".factory");
    if text.lines().any(listed) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)?;
    let separator = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    file.write_all(format!("{separator}{EXCLUDE}\n").as_bytes())?;
    Ok(())
}

/// The commit `HEAD` is at: where a run's branch is cut.
pub fn head_commit(repo: &Path) -> SeamResult<String> {
    let head = git(repo, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .map_err(|_| "the repository has no commit yet; a run's branch is cut from HEAD")?;
    Ok(head.trim().to_string())
}

/// Every file at or under each of `paths` in `commit`, with its bytes: what a run starts from,
/// whatever the working tree holds.
pub fn files_at(repo: &Path, commit: &str, paths: &[&str]) -> SeamResult<Vec<(String, Vec<u8>)>> {
    let mut args = vec!["ls-tree", "-r", "-z", "--full-tree", commit, "--"];
    args.extend_from_slice(paths);
    let listed = git(repo, &args)?;
    let mut files = Vec::new();
    for entry in listed.split('\0').filter(|entry| !entry.is_empty()) {
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split(' ');
        let (Some(_mode), Some("blob"), Some(object)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let output = unlocated(Command::new("git").arg("-C").arg(repo))
            .args(["cat-file", "blob", object])
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            return Err(format!("git cat-file blob {object} failed for {path}").into());
        }
        files.push((path.to_string(), output.stdout));
    }
    Ok(files)
}

/// The runtime commits as the user, on the user's branch: without an identity it can't.
pub fn check_identity(dir: &Path) -> SeamResult<()> {
    for ident in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
        git(dir, &["var", ident]).map_err(|error| {
            format!(
                "git has no identity for the run's commits, which land on your branch ({error}); set it with `git config --global user.name \"Your Name\"` and `git config --global user.email you@example.com`, or without --global for this repository only"
            )
        })?;
    }
    Ok(())
}

/// The run's worktree, on the run's branch.
pub struct GitWorkspace {
    worktree: PathBuf,
    branch: String,
}

impl GitWorkspace {
    /// The workspace of an existing worktree of the run's `branch`.
    pub fn open(worktree: impl Into<PathBuf>, branch: &str) -> GitWorkspace {
        GitWorkspace {
            worktree: worktree.into(),
            branch: branch.to_string(),
        }
    }

    /// Cuts `branch` from the repository's current `HEAD` and checks it out at `worktree`.
    pub fn create(repo: &Path, branch: &str, worktree: &Path) -> SeamResult<GitWorkspace> {
        GitWorkspace::create_at(repo, branch, worktree, &head_commit(repo)?)
    }

    /// Cuts `branch` at `commit` and checks it out at `worktree`.
    pub fn create_at(
        repo: &Path,
        branch: &str,
        worktree: &Path,
        head: &str,
    ) -> SeamResult<GitWorkspace> {
        let path = worktree.to_str().ok_or("the worktree path is not UTF-8")?;
        git(
            repo,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                branch,
                path,
                head.trim(),
            ],
        )?;
        Ok(GitWorkspace::open(worktree, branch))
    }

    fn git(&self, args: &[&str]) -> SeamResult<String> {
        git(&self.worktree, args)
    }

    /// Removes the locks that a git killed with its machine left on this worktree and its branch;
    /// every later git would refuse to go on. The driver has the run and has ended what was left of
    /// its workers, so no git that is alive holds them.
    fn unlock(&self) -> SeamResult<()> {
        let branch = format!("refs/heads/{}", self.branch);
        for name in ["index", "HEAD", &branch] {
            let path = self.git(&["rev-parse", "--git-path", name])?;
            let path = self.worktree.join(format!("{}.lock", path.trim_end()));
            match fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {error}", path.display()).into());
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl Workspace for GitWorkspace {
    /// The commit the worktree is at. When the run's branch isn't what is checked out there, the
    /// answer says so, and never equals a commit the runtime recorded: the next commit would
    /// not land on the run's branch.
    fn head(&self) -> SeamResult<String> {
        let commit = self
            .git(&["rev-parse", "--verify", "HEAD"])?
            .trim()
            .to_string();
        let checked_out = unlocated(Command::new("git").arg("-C").arg(&self.worktree))
            .args(["symbolic-ref", "--quiet", "HEAD"])
            .stdin(Stdio::null())
            .output()?;
        let checked_out = String::from_utf8_lossy(&checked_out.stdout)
            .trim()
            .to_string();
        if checked_out == format!("refs/heads/{}", self.branch) {
            Ok(commit)
        } else if checked_out.is_empty() {
            Ok(format!("{commit} (a detached HEAD, not {})", self.branch))
        } else {
            Ok(format!("{commit} (on {checked_out}, not {})", self.branch))
        }
    }

    fn commit(&self, message: &str) -> SeamResult<String> {
        self.git(&["add", "--all"])?;
        let staged = unlocated(Command::new("git").arg("-C").arg(&self.worktree))
            .args(["diff", "--cached", "--quiet"])
            .stdin(Stdio::null())
            .status()?;
        match staged.code() {
            Some(0) => return self.head(),
            Some(1) => {}
            _ => return Err(format!("git diff --cached failed: {staged}").into()),
        }
        check_identity(&self.worktree)?;
        // The user's own settings apply: hooks, signing.
        self.git(&["commit", "--quiet", "-m", message])?;
        self.head()
    }

    fn restore(&self) -> SeamResult<()> {
        self.git(&["reset", "--quiet", "--hard", "HEAD"])?;
        // Ignored files stay: build caches are no one's work, and `commit` never takes them.
        self.git(&["clean", "--quiet", "--force", "-d"])?;
        Ok(())
    }

    fn changes(&self) -> SeamResult<Vec<String>> {
        // `-z`: names as they are, unquoted. Without renames, a rename is its two paths.
        let status = self.git(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ])?;
        let mut paths: Vec<String> = status
            .split('\0')
            .filter_map(|entry| entry.get(3..))
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    fn reset(&self, head: &str) -> SeamResult<()> {
        self.unlock()?;
        // `-B` moves the branch back and checks it out, from wherever the worker left HEAD.
        self.git(&["checkout", "--quiet", "--force", "-B", &self.branch, head])?;
        self.restore()
    }

    fn finish(&self, delete_branch: bool) -> SeamResult<()> {
        if self.worktree.exists() {
            // From the main checkout: git can't remove the worktree it runs in.
            let repo = product_repo(&self.worktree)?;
            let path = self
                .worktree
                .to_str()
                .ok_or("the worktree path is not UTF-8")?;
            git(&repo, &["worktree", "remove", "--force", path])?;
            if delete_branch {
                git(&repo, &["branch", "--quiet", "-D", &self.branch])?;
            }
        }
        Ok(())
    }

    fn diff(&self, base: &str, head: &str) -> SeamResult<String> {
        // The flags `factory view` uses: no colour, external diff or text conversion, and the
        // prefixes ORF's paths are read from, whatever the user configured.
        git(
            &self.repo()?,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "-U3",
                &format!("{base}..{head}"),
            ],
        )
    }

    fn files(&self, path: &str) -> SeamResult<Vec<(String, Vec<u8>)>> {
        let listed = self.git(&[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            path,
        ])?;
        let mut paths: Vec<&str> = listed.split('\0').filter(|p| !p.is_empty()).collect();
        paths.sort();
        paths.dedup();
        let mut files = Vec::new();
        for path in paths {
            // A tracked file the worker deleted is listed but gone.
            if let Some(bytes) = self.worktree_file(path)? {
                files.push((path.to_string(), bytes));
            }
        }
        Ok(files)
    }

    fn in_commit(&self, commit: &str, path: &str) -> SeamResult<bool> {
        let listed = git(
            &self.repo()?,
            &["ls-tree", "-z", "--full-tree", commit, "--", path],
        )?;
        Ok(!listed.is_empty())
    }

    fn changed_files(&self, from: &str, to: &str) -> SeamResult<Vec<ChangedFile>> {
        let listed = git(
            &self.repo()?,
            &["diff", "--numstat", "--no-color", &format!("{from}..{to}")],
        )?;
        Ok(listed
            .lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let (added, deleted, path) = (parts.next()?, parts.next()?, parts.next()?);
                Some(ChangedFile {
                    path: path.to_string(),
                    lines: added.parse().ok().zip(deleted.parse().ok()),
                })
            })
            .collect())
    }
}

impl GitWorkspace {
    fn worktree_file(&self, path: &str) -> SeamResult<Option<Vec<u8>>> {
        match fs::read(self.worktree.join(path)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{path}: {error}").into()),
        }
    }

    /// Where commits can be read: the worktree, or the main checkout once the worktree is gone.
    fn repo(&self) -> SeamResult<PathBuf> {
        if self.worktree.exists() {
            Ok(self.worktree.clone())
        } else {
            let parent = self.worktree.parent().ok_or("the worktree has no parent")?;
            product_repo(parent)
        }
    }
}

/// The run's ORF log, under `refs/orf/<run-id>` in the product repository.
pub struct RefReview {
    log: orf::RefLog,
}

impl RefReview {
    /// The review of run `run` in `repo`.
    pub fn new(repo: &Path, run: &str) -> SeamResult<RefReview> {
        Ok(RefReview {
            log: orf::RefLog::new(repo, &format!("refs/orf/{run}"))?,
        })
    }

    /// Starts the review of a new run with `text`, lines of another run's.
    pub(crate) fn begin(&self, text: &str) -> SeamResult<()> {
        Ok(self.log.begin(text)?)
    }
}

impl Review for RefReview {
    fn read(&self) -> SeamResult<String> {
        Ok(self
            .log
            .read()?
            .map(|snapshot| snapshot.text)
            .unwrap_or_default())
    }

    fn append(&self, event: &serde_json::Value) -> SeamResult<()> {
        self.log.append(event)?;
        Ok(())
    }

    fn append_checked(&self, event: &serde_json::Value) -> SeamResult<Result<(), Vec<String>>> {
        self.append_all(std::slice::from_ref(event))
    }

    fn append_all(&self, events: &[serde_json::Value]) -> SeamResult<Result<(), Vec<String>>> {
        match self.log.append_all(events) {
            Ok(_) => Ok(Ok(())),
            Err(orf::AppendError::Refused(diagnostics)) => {
                Ok(Err(diagnostics.iter().map(ToString::to_string).collect()))
            }
            Err(error) => Err(error.into()),
        }
    }

    fn discard(&self) -> SeamResult<()> {
        git(self.log.repo(), &["update-ref", "-d", self.log.name()])?;
        Ok(())
    }
}
