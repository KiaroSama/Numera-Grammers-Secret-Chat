use crate::{
    aes_ige::IgeEncryptor,
    error::{Error, Result},
    files::{FileKey, encrypted_size},
};
use std::{
    future::Future,
    io::{self, Read},
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, ReadBuf};
use zeroize::{Zeroize, Zeroizing};
// Padding and IV state are shared across upload parts. A running blocking
// refill owns its source and zeroizing key copies until the worker is joined.
struct CipherReader<R> {
    source: R,
    cipher: IgeEncryptor,
    left: u64,
    padding: Option<Zeroizing<Vec<u8>>>,
    plain: Zeroizing<Vec<u8>>,
    ready: Zeroizing<Vec<u8>>,
    ready_len: usize,
    offset: usize,
    pub size: u64,
}
impl<R: Read> CipherReader<R> {
    pub fn new(source: R, size: u64, key: FileKey) -> Result<Self> {
        let encrypted = encrypted_size(size)?;
        let mut padding = vec![0; (encrypted - size) as usize];
        getrandom::fill(&mut padding).map_err(|_| Error::Randomness)?;
        Self::new_with_padding(source, size, key, padding)
    }
    /// Use exactly the final block's padding, e.g. for reproducible wire vectors.
    pub fn new_with_padding(source: R, size: u64, key: FileKey, padding: Vec<u8>) -> Result<Self> {
        let padding = Zeroizing::new(padding);
        let encrypted = encrypted_size(size)?;
        if padding.len() != (encrypted - size) as usize {
            return Err(Error::MediaField { field: "padding" });
        }
        let cipher = IgeEncryptor::new(key.key(), key.iv());
        Ok(Self {
            source,
            cipher,
            left: size,
            padding: Some(padding),
            plain: Zeroizing::new(Vec::new()),
            ready: Zeroizing::new(Vec::new()),
            ready_len: 0,
            offset: 0,
            size: encrypted,
        })
    }
    fn refill(&mut self) -> io::Result<()> {
        const PART_BYTES: usize = 512 * 1024;
        if self.offset < self.ready_len {
            return Ok(());
        }
        self.ready_len = 0;
        self.offset = 0;
        if self.left == 0 && self.padding.is_none() {
            if !self.ready.is_empty() {
                self.ready.zeroize();
            }
            return Ok(());
        }
        // Allocate the reusable 512 KiB buffer once so refills never re-allocate or double-zeroize.
        let remaining_total = self
            .left
            .saturating_add(self.padding.as_ref().map_or(0, |p| p.len() as u64))
            .saturating_add(self.plain.len() as u64);
        let target_cap = if remaining_total >= PART_BYTES as u64 {
            PART_BYTES
        } else {
            (remaining_total as usize).div_ceil(16) * 16
        };
        if self.ready.len() < target_cap {
            self.ready.resize(target_cap, 0);
        }
        let mut filled = 0usize;
        if !self.plain.is_empty() {
            let n = self.plain.len();
            self.ready[..n].copy_from_slice(&self.plain);
            self.plain.zeroize();
            filled = n;
        }
        let limit = self.ready.len().min(PART_BYTES);
        while filled < limit && self.left > 0 {
            let want = self.left.min((limit - filled) as u64) as usize;
            let read = loop {
                match self.source.read(&mut self.ready[filled..filled + want]) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        self.ready[filled..filled + want].zeroize();
                        self.ready[..filled].zeroize();
                        return Err(e);
                    }
                    Ok(n) => break n,
                }
            };
            if read == 0 {
                self.ready[..filled].zeroize();
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "The media source ended before its declared size",
                ));
            }
            filled += read;
            self.left -= read as u64;
        }
        if self.left == 0
            && let Some(mut padding) = self.padding.take()
        {
            let p_len = padding.len();
            if filled + p_len > self.ready.len() {
                self.ready.resize(filled + p_len, 0);
            }
            self.ready[filled..filled + p_len].copy_from_slice(&padding);
            padding.zeroize();
            filled += p_len;
        }
        let whole = filled / 16 * 16;
        if whole < filled {
            self.plain.extend_from_slice(&self.ready[whole..filled]);
            self.ready[whole..filled].zeroize();
        }
        if whole > 0 {
            self.cipher.encrypt_in_place(&mut self.ready[..whole]);
        }
        if whole < self.ready.len() {
            self.ready[whole..].zeroize();
        }
        self.ready_len = whole;
        Ok(())
    }
}
impl<R: Read> Read for CipherReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        self.refill()?;
        let n = buffer.len().min(self.ready_len - self.offset);
        buffer[..n].copy_from_slice(&self.ready[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}
/// Bounded AES-IGE streaming reader. Async reads execute synchronous sources on
/// the blocking pool; an already running caller Read must cooperate to finish.
pub struct EncryptingReader<R> {
    state: Option<CipherReader<R>>,
    pending: Option<super::blocking::Blocking<(CipherReader<R>, io::Result<()>)>>,
    coordination: Option<std::sync::Arc<super::source::RefillCoord>>,
    pub size: u64,
}
impl<R: Read> EncryptingReader<R> {
    pub fn new(source: R, size: u64, key: FileKey) -> Result<Self> {
        let state = CipherReader::new(source, size, key)?;
        Ok(Self {
            size: state.size,
            state: Some(state),
            pending: None,
            coordination: None,
        })
    }
    /// Use exactly the final block's padding for reproducible wire vectors.
    pub fn new_with_padding(source: R, size: u64, key: FileKey, padding: Vec<u8>) -> Result<Self> {
        let state = CipherReader::new_with_padding(source, size, key, padding)?;
        Ok(Self {
            size: state.size,
            state: Some(state),
            pending: None,
            coordination: None,
        })
    }
    pub(crate) fn with_coordination(
        mut self,
        coordination: std::sync::Arc<super::source::RefillCoord>,
    ) -> Self {
        self.coordination = Some(coordination);
        self
    }
}
impl<R: Read> Read for EncryptingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let state = self.state.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "an asynchronous source read is pending",
            )
        })?;
        let _lease = self
            .coordination
            .as_ref()
            .map(|coordination| coordination.reserve()?.enter())
            .transpose()?;
        state.read(buffer)
    }
}
impl<R: Read + Send + Unpin + 'static> AsyncRead for EncryptingReader<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buffer.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            if let Some(pending) = this.pending.as_mut() {
                let polled = Pin::new(pending).poll(cx);
                let (state, result) = match polled {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(error)) => {
                        this.pending = None;
                        return Poll::Ready(Err(io::Error::other(error)));
                    }
                    Poll::Ready(Ok(value)) => value,
                };
                this.pending = None;
                this.state = Some(state);
                if let Err(error) = result {
                    return Poll::Ready(Err(error));
                }
            }
            let Some(state) = this.state.as_mut() else {
                return Poll::Ready(Err(io::Error::other("encrypted source is unavailable")));
            };
            if state.offset < state.ready_len || (state.left == 0 && state.padding.is_none()) {
                let count = buffer.remaining().min(state.ready_len - state.offset);
                buffer.put_slice(&state.ready[state.offset..state.offset + count]);
                state.offset += count;
                return Poll::Ready(Ok(()));
            }
            let lease = match this
                .coordination
                .as_ref()
                .map(|coordination| coordination.reserve())
                .transpose()
            {
                Ok(lease) => lease,
                Err(error) => return Poll::Ready(Err(error)),
            };
            let Some(mut state) = this.state.take() else {
                return Poll::Ready(Err(io::Error::other("encrypted source is unavailable")));
            };
            match super::blocking::spawn(move |cancelled| {
                let result = if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "source read was cancelled",
                    ))
                } else {
                    match lease.map(|lease| lease.enter()).transpose() {
                        Ok(active) => {
                            let result = if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                                Err(io::Error::new(
                                    io::ErrorKind::Interrupted,
                                    "source read was cancelled",
                                ))
                            } else {
                                state.refill()
                            };
                            // Release cursor custody in this worker, before
                            // returning state to any asynchronous monitor.
                            drop(active);
                            result
                        }
                        Err(error) => Err(error),
                    }
                };
                (state, result)
            }) {
                Ok(pending) => this.pending = Some(pending),
                Err(error) => return Poll::Ready(Err(io::Error::other(error))),
            }
        }
    }
}
