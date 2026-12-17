//! Bootleg Toolbox as a library: everything but the entry point (src/main.rs), so that
//! tests and fuzz targets can reach the file readers.

pub mod app;
pub mod audio;
pub mod decision;
pub mod dsp;
pub mod encode;
pub mod encoders;
pub mod dvd;
pub mod files;
pub mod foldertags;
pub mod fonts;
pub mod help;
pub mod integration;
pub mod lossless;
pub mod aactrace;
pub mod mp2trace;
pub mod mp3trace;
pub mod opustrace;
pub mod matroska;
pub mod mediainfo;
pub mod ops;
pub mod prof;
pub mod report;
pub mod sbe;
pub mod setlistfm;
pub mod sharecard;
pub mod torrent_check;
pub mod update;
pub mod shn;
pub mod speed;
pub mod video;
pub mod wv;
pub mod spectrogram;
pub mod tagging;
pub mod undo;
pub(crate) mod wire;
