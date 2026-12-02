//! Extensions: tools added to Portix as WebAssembly files, separate from SSH.
//! An extension never sees SSH profiles, terminals or their secrets; what it
//! may do is what its manifest asks and the user allowed.

pub mod manifest;
