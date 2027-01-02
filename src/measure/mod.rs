//! The measurements of the Stage 3 components, as library calls.
//!
//! The `loudness`, `silence`, `black` and `analyze` components report what these
//! functions return. Any component can call the same functions on what it has
//! just written, so that its exit verification (the first layer of overall
//! design §6-5) can look at the content and not only at the headers that
//! probe reads. The definitions are those of the component specifications.

pub mod black;
pub mod faults;
pub mod keyframes;
pub mod loudness;
pub mod silence;
pub mod wav;
