//! [`trellis_clip::shield::buffer`] keeps content out of swap. A program of its own: what is
//! locked is counted for the whole process, and other tests lock memory too.

use rustix::process::Resource;
use trellis_clip::shield::buffer;

#[test]
fn a_buffer_is_locked_in_memory() -> Result<(), Box<dyn std::error::Error>> {
    let locked = || -> Result<u64, Box<dyn std::error::Error>> {
        let status = std::fs::read_to_string("/proc/self/status")?;
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("VmLck:"))
            .ok_or("no VmLck")?;
        Ok(line.trim().trim_end_matches(" kB").parse()?)
    };
    let limit = rustix::process::getrlimit(Resource::Memlock).current;
    let before = locked()?;
    let content = buffer(256 * 1024);
    assert!(content.is_empty());
    assert!(content.capacity() >= 256 * 1024);
    if limit.is_none_or(|bytes| bytes >= 1024 * 1024) {
        assert!(locked()? >= before + 256, "the buffer is not locked");
    }
    assert_eq!(buffer(0).capacity(), 0);
    Ok(())
}
