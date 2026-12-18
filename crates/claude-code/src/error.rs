use std::fmt;

/// Why `sync` or `verify` refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The factory can't be synced as it is; nothing was written. One line per problem.
    Invalid(Vec<String>),
    /// A skill source couldn't be fetched or doesn't hold what its entry names.
    Source(String),
    /// Reading or writing a file failed.
    Io(String),
    /// `verify`: the synced files differ from `sync.lock`. One line per file.
    Stale(Vec<String>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Invalid(problems) => {
                writeln!(f, "the factory can't be synced; nothing was written:")?;
                for problem in problems {
                    writeln!(f, "  {problem}")?;
                }
                Ok(())
            }
            Error::Source(message) | Error::Io(message) => writeln!(f, "{message}"),
            Error::Stale(differences) => {
                writeln!(f, "the synced files don't match .factory/sync.lock:")?;
                for difference in differences {
                    writeln!(f, "  {difference}")?;
                }
                writeln!(
                    f,
                    "run `factory sync <factory> <product-repo>` and commit the .claude files"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn io(path: &std::path::Path, error: std::io::Error) -> Error {
    Error::Io(format!("{}: {error}", path.display()))
}
