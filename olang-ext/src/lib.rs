//! olang-ext: olang modules written in Rust.
//!
//! An extension is an ordinary crate that depends on this one. It builds
//! a [`Module`] — a name, the capabilities it uses, and its functions —
//! and a project's own olang (made by `olang ext build`) registers it at
//! start. From then on the module is in scope in every program, as `math`
//! and `json` are, and both of olang's execution tiers call the same Rust.
//!
//! This crate does not depend on olang. Values cross as [`ExtValue`], and
//! olang converts them at the boundary; a value of the extension's own
//! type ([`ExtObject`]) crosses as one shared `Arc`, never copied.
//!
//! ```
//! use olang_ext::prelude::*;
//!
//! fn dot(_cx: &Ctx, args: &Args) -> Result<ExtValue, Raise> {
//!     let a: Vec<f64> = args.get(0)?;
//!     let b: Vec<f64> = args.get(1)?;
//!     if a.len() != b.len() {
//!         return Err(Raise::new(format!("lengths differ: {} and {}", a.len(), b.len())));
//!     }
//!     ret(a.iter().zip(&b).map(|(x, y)| x * y).sum::<f64>())
//! }
//!
//! pub fn module() -> Module {
//!     Module::new("fastmath").func("dot", &["a", "b"], dot)
//! }
//! ```
//!
//! A module written in Zig (or C) crosses the C ABI in [`c`]: the Zig
//! package `olang_ext.zig` makes its description, [`zig::build`] compiles
//! it from a `build.rs`, and [`zig_module!`] reads it as a [`Module`].
//!
//! Its version moves in lockstep with olang's (olang-ext 1.1.x is olang
//! 1.1.x), and a change to the API is recorded in olang's CHANGELOG.

pub mod c;
mod convert;
mod ctx;
mod module;
mod object;
mod value;
pub mod zig;

pub use convert::{Bytes, FromExt, IntoExt, ret};
pub use ctx::{Ctx, StopFn};
pub use module::{Args, Cap, ExtFn, Func, Module, Raise};
pub use object::{ExtObject, Named, Obj, obj};
pub use value::ExtValue;

/// `#[olang_ext::module]` and `#[olang_ext::object]`: a module written as
/// plain typed Rust functions (see each for what it generates).
pub use olang_ext_macros::{module, object};

/// The version of this API: this crate's major and minor, which are
/// olang's. olang refuses a module built against another minor version,
/// naming both.
pub const API_VERSION: (u32, u32) = (
    parse_u32(env!("CARGO_PKG_VERSION_MAJOR")),
    parse_u32(env!("CARGO_PKG_VERSION_MINOR")),
);

const fn parse_u32(digits: &str) -> u32 {
    let bytes = digits.as_bytes();
    let mut value = 0;
    let mut i = 0;
    while i < bytes.len() {
        value = value * 10 + (bytes[i] - b'0') as u32;
        i += 1;
    }
    value
}

/// Everything an extension usually needs.
pub mod prelude {
    pub use crate::{
        Args, Bytes, Cap, Ctx, ExtObject, ExtValue, FromExt, IntoExt, Module, Named, Obj, Raise,
        obj, ret,
    };
}
