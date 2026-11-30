//! `read_exact_at` on a `File` on both systems (Linux: `pread` through `FileExt`; Windows:
//! `seek_read`, which may return short reads, so it loops). Callers `use vicrec::fileat::ReadAt;`
//! instead of `std::os::unix::fs::FileExt`.

use std::fs::File;
use std::io;

pub trait ReadAt {
    /// Fills `buf` from byte `offset` of the file, or fails (`UnexpectedEof` at the end).
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

#[cfg(unix)]
impl ReadAt for File {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buf, offset)
    }
}

#[cfg(windows)]
impl ReadAt for File {
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match self.seek_read(buf, offset) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "read_exact_at: end of file")),
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
