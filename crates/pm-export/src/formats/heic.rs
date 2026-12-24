//! HEIC through macOS, which has the encoder and the right to use it.

use anyhow::{Context, Result, ensure};
use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFNumber, CFString};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
};

/// Turns another file into HEIC, along with its colours and details.
pub(super) fn encode(file: &[u8], quality: u8) -> Result<Vec<u8>> {
    let failed = "macOS could not write the HEIC file";
    let data = CFData::from_bytes(file);
    let kind = CFString::from_static_str("public.heic");
    // SAFETY: these are plain calls with valid objects, which stay alive until
    // the end. The one option is a number, as the key asks for.
    unsafe {
        let source = CGImageSource::with_data(&data, None).context(failed)?;
        let out = CFMutableData::new(None, 0).context(failed)?;
        let target = CGImageDestination::with_data(&out, &kind, 1, None).context(failed)?;
        let quality = CFNumber::new_f64(f64::from(quality) / 100.0);
        let options =
            CFDictionary::from_slices(&[kCGImageDestinationLossyCompressionQuality], &[&*quality]);
        target.add_image_from_source(&source, 0, Some(options.as_opaque()));
        ensure!(target.finalize(), failed);
        Ok(out.to_vec())
    }
}
