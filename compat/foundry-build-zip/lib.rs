//! Foundry reads deflated native libraries from NuGet packages during compilation.
//! Keep its parser aligned with the app without changing the pinned inference runtime.
use archive_reader::result::ZipResult;
use std::io::{self, Read, Seek};

pub struct ZipArchive<R>(archive_reader::ZipArchive<R>);

impl<R: Read + Seek> ZipArchive<R> {
    pub fn new(reader: R) -> ZipResult<Self> {
        archive_reader::ZipArchive::new(reader).map(Self)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn by_index(&mut self, index: usize) -> ZipResult<NativeEntry<'_, R>> {
        let file = self.0.by_index(index)?;
        // Foundry expects an infallible name accessor. Reject malformed names at lookup.
        let name = file.name()?.into_owned();
        Ok(NativeEntry { file, name })
    }
}

pub struct NativeEntry<'a, R: Read> {
    file: archive_reader::read::ZipFile<'a, R>,
    name: String,
}

impl<R: Read> NativeEntry<'_, R> {
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl<R: Read> Read for NativeEntry<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}
