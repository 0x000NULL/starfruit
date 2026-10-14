//! RDRAM's ninth bits (two per 16-bit halfword: coverage under color pixels, dz under Z), shared
//! by the RDP's replicas when it draws on more than one worker. Each replica draws only the rows
//! of its bands, and every color or Z image change is a barrier for all of them, so no byte is
//! written by one replica while another reads or writes it. Bytes are read and written through
//! the raw pointer only, never through a reference to the whole buffer.

use std::sync::Arc;

struct Buf {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the buffer is shared only between an RDP's replicas, under the row rules above.
unsafe impl Send for Buf {}
unsafe impl Sync for Buf {}

impl Drop for Buf {
    fn drop(&mut self) {
        // SAFETY: ptr and len came from Box::into_raw of a boxed slice of that length.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.ptr, self.len)) });
    }
}

pub struct Hidden(Arc<Buf>);

impl Hidden {
    pub fn new(len: usize) -> Hidden {
        Hidden::from_vec(vec![0; len])
    }

    fn from_vec(v: Vec<u8>) -> Hidden {
        let len = v.len();
        let ptr = Box::into_raw(v.into_boxed_slice()) as *mut u8;
        Hidden(Arc::new(Buf { ptr, len }))
    }

    pub fn len(&self) -> usize {
        self.0.len
    }

    #[inline]
    pub fn get(&self, i: usize) -> Option<u8> {
        // SAFETY: in bounds; see the module doc for the sharing rules.
        (i < self.0.len).then(|| unsafe { self.0.ptr.add(i).read() })
    }

    #[inline]
    pub fn set(&self, i: usize, v: u8) {
        if i < self.0.len {
            // SAFETY: in bounds; see the module doc for the sharing rules.
            unsafe { self.0.ptr.add(i).write(v) }
        }
    }

    /// The same buffer, for another replica.
    pub fn share(&self) -> Hidden {
        Hidden(self.0.clone())
    }

    pub fn to_vec(&self) -> Vec<u8> {
        (0..self.0.len).map(|i| self.get(i).unwrap_or(0)).collect()
    }
}

/// A copy of the bits (a save state, a serial RDP), not shared with this buffer's replicas.
impl Clone for Hidden {
    fn clone(&self) -> Hidden {
        Hidden::from_vec(self.to_vec())
    }
}

/// Encoded as the Vec<u8> it used to be, so save states keep their layout.
#[cfg(feature = "savestate")]
impl serde::Serialize for Hidden {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_vec().serialize(s)
    }
}

#[cfg(feature = "savestate")]
impl<'de> serde::Deserialize<'de> for Hidden {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Hidden, D::Error> {
        Ok(Hidden::from_vec(Vec::<u8>::deserialize(d)?))
    }
}
