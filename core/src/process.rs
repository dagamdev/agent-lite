//! Arranque de otros programas sin que aparezca una consola.

use std::{ffi::OsStr, process::Command};

pub fn hidden(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut, reason = "solo cambia en Windows")]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}
