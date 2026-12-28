//! The files of the imported textures, without the GPU: the importer writes them, the
//! streaming reads them a piece at a time.
//!
//! - [`ktx2`]: the texture itself, a level after the other. Enough for most of them.
//! - [`tiles`]: the large levels of a virtual texture, cut into tiles that are read one by
//!   one. The small levels stay in a KTX2 next to it.

pub mod ktx2;
pub mod tiles;
