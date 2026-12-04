#![allow(warnings)]
// TaroMesh vendored copy of the MIT-licensed scrap screen-capture crate.
// The original code targets Rust 2015/winapi 0.2; keep it isolated from the
// workspace lint policy rather than rewriting the capture backend.
#[macro_use]
extern crate cfg_if;
extern crate libc;

#[cfg(quartz)]
extern crate block;
#[cfg(quartz)]
pub mod quartz;

#[cfg(x11)]
pub mod x11;

#[cfg(dxgi)]
extern crate winapi;
#[cfg(dxgi)]
pub mod dxgi;

mod common;
pub use common::*;
