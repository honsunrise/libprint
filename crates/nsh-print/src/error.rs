//! Error types for `nsh-print` with stable Native Shell error codes.

#![forbid(unsafe_code)]

use std::fmt;

use libprint::PrintError;
#[cfg(feature = "nsh")]
use nsh_core::element::{JsError, codes};

/// Error returned by `nsh-print` capability guards and printing operations.
#[derive(Debug)]
pub enum NshPrintError {
    /// Native Shell capability denied the requested operation.
    AccessDenied {
        /// Human-readable denial reason.
        message: String,
        /// Capability category (e.g. `"application"`, `"network"`, `"fs.read"`).
        capability: String,
        /// Target resource or operation name.
        target: String,
    },
    /// Underlying `libprint` engine error.
    Engine(PrintError),
}

impl NshPrintError {
    /// Returns a stable machine-readable error code for this error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::AccessDenied { .. } => "ERR_ACCESS_DENIED",
            Self::Engine(err) => err.code(),
        }
    }
}

impl From<PrintError> for NshPrintError {
    fn from(err: PrintError) -> Self {
        Self::Engine(err)
    }
}

impl fmt::Display for NshPrintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AccessDenied { message, .. } => f.write_str(message),
            Self::Engine(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for NshPrintError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AccessDenied { .. } => None,
            Self::Engine(err) => Some(err),
        }
    }
}

#[cfg(feature = "nsh")]
impl From<NshPrintError> for JsError {
    fn from(error: NshPrintError) -> Self {
        match error {
            NshPrintError::AccessDenied {
                message,
                capability,
                target,
            } => JsError::access_denied(message, &capability, target),
            NshPrintError::Engine(err) => {
                let code = err.code();
                let msg = err.to_string();
                match err {
                    PrintError::InvalidArgument(_) => JsError::Type(msg).with_code(code),
                    PrintError::Unavailable(_) => JsError::Error(msg).with_code(codes::UNAVAILABLE),
                    _ => JsError::Error(msg).with_code(code),
                }
            },
        }
    }
}
