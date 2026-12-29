//! File operations that differ between systems.

pub use platform::{prepare, read_at, write_at};

#[cfg(not(windows))]
mod platform {
    use std::{
        fs::File,
        io::{Error, Result},
        os::{fd::AsRawFd, unix::fs::FileExt},
    };

    pub fn write_at(file: &File, buffer: &[u8], offset: u64) -> Result<()> {
        file.write_all_at(buffer, offset)
    }

    pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> Result<()> {
        file.read_exact_at(buffer, offset)
    }

    /// Called on an empty file before it is extended. Extending already creates a sparse file, so
    /// only the opposite needs work. Filesystems that cannot reserve space stay sparse.
    pub fn prepare(file: &File, size: u64, sparse: bool) -> Result<()> {
        // SAFETY: the descriptor is valid for the lifetime of `file`.
        if sparse || unsafe { libc::fallocate64(file.as_raw_fd(), 0, 0, size as libc::off64_t) } == 0 {
            return Ok(());
        }
        let error = Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ENOSPC | libc::EFBIG | libc::EDQUOT) => Err(error),
            _ => Ok(()),
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        fs::File,
        io::{ErrorKind, Result},
        os::windows::{fs::FileExt, io::AsRawHandle},
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};

    pub fn write_at(file: &File, mut buffer: &[u8], mut offset: u64) -> Result<()> {
        while !buffer.is_empty() {
            match file.seek_write(buffer, offset)? {
                0 => return Err(ErrorKind::WriteZero.into()),
                count => {
                    buffer = &buffer[count..];
                    offset += count as u64;
                }
            }
        }
        Ok(())
    }

    pub fn read_at(file: &File, mut buffer: &mut [u8], mut offset: u64) -> Result<()> {
        while !buffer.is_empty() {
            match file.seek_read(buffer, offset)? {
                0 => return Err(ErrorKind::UnexpectedEof.into()),
                count => {
                    buffer = &mut buffer[count..];
                    offset += count as u64;
                }
            }
        }
        Ok(())
    }

    /// Called on an empty file before it is extended. Extending reserves the space unless the file
    /// is marked as sparse first. FAT and exFAT cannot do that, so a failure is not an error.
    pub fn prepare(file: &File, _: u64, sparse: bool) -> Result<()> {
        if sparse {
            let mut returned = 0;
            // SAFETY: the handle is valid for the lifetime of `file`, and there are no buffers.
            unsafe {
                DeviceIoControl(
                    file.as_raw_handle(),
                    FSCTL_SET_SPARSE,
                    null(),
                    0,
                    null_mut(),
                    0,
                    &mut returned,
                    null_mut(),
                )
            };
        }
        Ok(())
    }
}
