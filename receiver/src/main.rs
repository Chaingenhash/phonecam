//! phonecam: use a phone as a webcam. Linux: the `phonecam` command line
//! (daemon writing to v4l2loopback, client commands). Windows: the tray app.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
mod unix_main;

#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    unix_main::main()
}

#[cfg(windows)]
fn main() {
    phonecam::win::app::run();
}
