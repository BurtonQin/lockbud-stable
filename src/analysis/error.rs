use rustc_public::Error as MirError;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum Error {
    #[error("rustc_public::errors::Error {0}")]
    MirError(#[from] MirError),
    #[error("parsing Error")]
    ParsingError,
    #[error("Unkown error")]
    Unknown,
}
