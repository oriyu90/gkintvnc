//! Streaming zlib inflate with exact input accounting.
//!
//! RFB's ZRLE and Tight encodings share long-lived zlib streams that span
//! many rectangles; the compressed byte count of each rectangle is known
//! up front (ZRLE length prefix / Tight compact length). The buffered
//! `read::ZlibDecoder` would pre-fetch beyond a rectangle's compressed
//! data, so instead this module drives `flate2::Decompress` (the low-level
//! streaming API) directly:
//!
//! * the inflate is fed **at most** the rectangle's compressed byte count,
//! * the produced output is charged to the per-update [`Budget`],
//! * a stream that ends early or produces too little output is an error
//!   (this is the `take(limit + 1)` cut-off semantics required by the
//!   safety plan, expressed as exact-count filling).

use flate2::{Decompress, FlushDecompress, Status};

use crate::conn::{Budget, Conn};
use crate::error::Error;

pub(crate) struct ZStream {
    d: Decompress,
    /// Set once the current deflate stream ended (Status::StreamEnd); the
    /// next rectangle is then expected to start a fresh zlib stream.
    finished: bool,
}

impl ZStream {
    pub fn new() -> Self {
        ZStream {
            d: Decompress::new(true),
            finished: false,
        }
    }

    /// Reset the zlib state (fresh stream, fresh header expected).
    pub fn reset(&mut self) {
        self.d.reset(true);
        self.finished = false;
    }

    /// Prepare for a new rectangle: continue the current stream, or start
    /// a fresh one if the previous deflate stream ended.
    pub fn begin(&mut self) {
        if self.finished {
            self.reset();
        }
    }

    /// Decompress exactly `out.len()` bytes, pulling compressed input from
    /// `conn` but never more than the remaining `in_left` bytes for this
    /// rectangle.
    ///
    /// * wait — read timeout while waiting for more compressed bytes,
    /// * budget — decompressed output is charged here (compressed input was
    ///   already charged when it was read from the socket),
    /// * what — static description used in truncation errors.
    pub fn inflate_exact(
        &mut self,
        conn: &mut Conn,
        out: &mut [u8],
        in_left: &mut u64,
        wait: std::time::Duration,
        budget: &mut Budget,
        what: &'static str,
    ) -> Result<(), Error> {
        let mut out_pos = 0usize;
        let mut no_progress = 0u32;
        while out_pos < out.len() {
            if self.finished {
                return Err(Error::Protocol("zlib stream ended early"));
            }
            // Make sure at least one compressed byte is buffered when the
            // rectangle still has input left. We are always mid-message
            // here, so a silent wait is an idle timeout, never soft.
            //
            // NOTE: `in_left == 0` does NOT mean the decompressor is dry.
            // Given a large input slice, miniz may consume (and internally
            // buffer) far more input than the current output buffer needs
            // — e.g. the whole rectangle to produce a 1-byte tile mode —
            // while reporting those bytes as consumed. The pending output
            // is then produced by further `decompress` calls with an empty
            // input slice, so the loop must keep calling until the output
            // is satisfied or no progress is made, instead of treating
            // exhausted input as truncation.
            if *in_left > 0 {
                conn.ensure_ahead(1, wait, budget)?;
            }
            let avail = (*in_left).min(conn.buffered() as u64) as usize;
            let ibefore = self.d.total_in();
            let obefore = self.d.total_out();
            let status = {
                let input = conn.view(avail);
                self.d
                    .decompress(input, &mut out[out_pos..], FlushDecompress::None)
                    .map_err(|_| Error::Protocol("corrupt zlib data"))?
            };
            let used_in = self.d.total_in().saturating_sub(ibefore) as usize;
            let used_out = self.d.total_out().saturating_sub(obefore) as usize;
            conn.advance(used_in);
            *in_left -= used_in as u64;
            out_pos += used_out;
            if used_out > 0 {
                budget.charge(used_out as u64)?;
            }
            match status {
                Status::StreamEnd => {
                    self.finished = true;
                    if out_pos < out.len() {
                        return Err(Error::Protocol("zlib stream ended early"));
                    }
                }
                Status::Ok | Status::BufError => {
                    if used_in == 0 && used_out == 0 {
                        // No input consumed and no output produced: with
                        // input exhausted this means genuine truncation;
                        // with input remaining it means the decoder needs
                        // more bytes (but ensure_ahead above already waited
                        // for some) — either way, bound the retries.
                        no_progress += 1;
                        if no_progress > 32 {
                            return Err(Error::Protocol(what));
                        }
                    } else {
                        no_progress = 0;
                    }
                }
            }
        }
        Ok(())
    }

    /// Consume the remaining `in_left` compressed bytes of a rectangle
    /// without keeping their (should-be-empty after a server flush)
    /// output. Required to keep shared zlib streams aligned between
    /// rectangles.
    pub fn drain(
        &mut self,
        conn: &mut Conn,
        in_left: &mut u64,
        wait: std::time::Duration,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        let mut sink = [0u8; 4096];
        while *in_left > 0 {
            if self.finished {
                // The deflate stream ended; the rest is trailing garbage
                // that never passes through inflate. Drop it on the floor.
                let skip = (*in_left).min(conn.buffered() as u64) as usize;
                if skip == 0 {
                    // Need more bytes from the socket just to discard them.
                    conn.ensure_ahead(1, wait, budget)?;
                    continue;
                }
                conn.advance(skip);
                *in_left -= skip as u64;
                continue;
            }
            conn.ensure_ahead(1, wait, budget)?;
            let avail = (*in_left).min(conn.buffered() as u64) as usize;
            let ibefore = self.d.total_in();
            let obefore = self.d.total_out();
            let status = {
                let input = conn.view(avail);
                self.d
                    .decompress(input, &mut sink, FlushDecompress::None)
                    .map_err(|_| Error::Protocol("corrupt zlib data"))?
            };
            let used_in = self.d.total_in().saturating_sub(ibefore) as usize;
            let used_out = self.d.total_out().saturating_sub(obefore) as usize;
            conn.advance(used_in);
            *in_left -= used_in as u64;
            if used_out > 0 {
                budget.charge(used_out as u64)?;
            }
            if status == Status::StreamEnd {
                self.finished = true;
            }
        }
        Ok(())
    }
}

impl Default for ZStream {
    fn default() -> Self {
        Self::new()
    }
}
