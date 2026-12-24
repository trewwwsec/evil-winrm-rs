//! Opted-in integration suites backed by real PowerShell and a strict WSMan adapter.
#[path = "local_powershell/cli.rs"]
mod cli;
#[path = "local_powershell/editor.rs"]
mod editor;
#[path = "local_powershell/empty_upload.rs"]
mod empty_upload;
#[path = "local_powershell/faults.rs"]
mod faults;
#[path = "local_powershell/fixture.rs"]
mod fixture;
#[path = "local_powershell/limits.rs"]
mod limits;
#[path = "local_powershell/persistent.rs"]
mod persistent;
#[path = "local_powershell/resuming.rs"]
mod resuming;
#[path = "local_powershell/session.rs"]
mod session;
