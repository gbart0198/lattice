//! Where an installed lattice lives on macOS. lattice.app (installer/macos/) has no updater
//! yet: the release only offers the Windows installer, so a macOS build never offers to update
//! itself.

use std::path::PathBuf;

pub fn install_dirs() -> Vec<PathBuf> {
    Vec::new()
}
