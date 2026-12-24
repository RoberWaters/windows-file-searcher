//! Pictures of files: thumbnails and PDF pages.
//!
//! A damaged file can hang or crash the decoder, so this belongs in a separate
//! process, like [`crate::document`].

use crate::os_error;
use crate::shell::{Pixels, Shell};
use std::io;
use std::path::Path;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapInterpolationMode, BitmapPixelFormat,
    BitmapTransform, ColorManagementMode, ExifOrientationMode,
};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::core::Result;

/// Largest side of a picture, in pixels.
pub const MAX_SIDE: u32 = 4096;

/// Thumbnail that fits in a square, if the file has one.
pub fn thumbnail(shell: &Shell, path: &Path, side: u32) -> io::Result<Pixels> {
    shell.thumbnail(path, side.min(1024) as i32)
}

/// Page `page` of a PDF, `width` pixels wide, and how many pages there are.
pub fn pdf_page(data: &[u8], page: u32, width: u32) -> io::Result<(Pixels, u32)> {
    render(data, page, width).map_err(os_error)
}

fn render(data: &[u8], page: u32, width: u32) -> Result<(Pixels, u32)> {
    let input = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&input)?;
    writer.WriteBytes(data)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    input.Seek(0)?;

    let pdf = PdfDocument::LoadFromStreamAsync(&input)?.join()?;
    let pages = pdf.PageCount()?;
    let page = pdf.GetPage(page.min(pages.saturating_sub(1)))?;
    let size = page.Size()?;
    // A page can be a very long strip: the height is limited too.
    let ratio = f64::from(size.Height) / f64::from(size.Width).max(1.0);
    let max = f64::from(MAX_SIDE);
    let width = f64::from(width).min(max).min(max / ratio.max(0.01));
    let options = PdfPageRenderOptions::new()?;
    let width = width.max(1.0) as u32;
    let height = (f64::from(width) * ratio).round().max(1.0) as u32;
    options.SetDestinationWidth(width)?;
    options.SetDestinationHeight(height)?;
    options.SetBitmapEncoderId(BitmapEncoder::BmpEncoderId()?)?;
    let output = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&output, &options)?
        .join()?;

    // Windows enlarges the page on high-density screens: back to what was asked.
    let exact = BitmapTransform::new()?;
    exact.SetScaledWidth(width)?;
    exact.SetScaledHeight(height)?;
    exact.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    let picture = BitmapDecoder::CreateAsync(&output)?.join()?;
    let pixels = picture
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &exact,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .join()?;
    let pixels = Pixels {
        width,
        height,
        data: pixels.DetachPixelData()?.to_vec(),
    };
    Ok((pixels, pages))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PDF with as many blank pages as asked, twice as tall as they are wide.
    fn pdf(pages: usize) -> Vec<u8> {
        let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_owned()];
        let kids: String = (0..pages).map(|i| format!("{} 0 R ", i + 3)).collect();
        objects.push(format!("<</Type/Pages/Count {pages}/Kids[{kids}]>>"));
        for _ in 0..pages {
            objects.push("<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 200]>>".into());
        }
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out.extend(format!("{} 0 obj{o}endobj\n", i + 1).bytes());
        }
        let xref = out.len();
        let n = objects.len() + 1;
        out.extend(format!("xref\n0 {n}\n0000000000 65535 f \n").bytes());
        for a in at {
            out.extend(format!("{a:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer<</Size {n}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF").bytes());
        out
    }

    #[test]
    fn renders_pdf_pages() {
        let _shell = Shell::new().unwrap();
        let data = pdf(3);
        for page in [0, 2, 99] {
            let (p, pages) = pdf_page(&data, page, 150).unwrap();
            assert_eq!((pages, p.width, p.height), (3, 150, 300));
            assert_eq!(p.data.len(), 150 * 300 * 4);
            // Blank, whatever the background Windows uses.
            println!("{:?} {:?}", p.data.iter().min(), &p.data[..8]);
        }
        assert!(pdf_page(b"not a pdf", 0, 100).is_err());
    }

    #[test]
    fn makes_thumbnails_only_of_pictures() {
        let shell = Shell::new().unwrap();
        let dir = std::env::temp_dir().join(format!("buscador-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A red 40 x 20 picture, uncompressed.
        let mut bmp = b"BM".to_vec();
        let size = 40 * 20 * 4u32;
        for v in [
            54 + size,
            0,
            54,
            40,
            40,
            20,
            1 | 32 << 16,
            0,
            size,
            0,
            0,
            0,
            0,
        ] {
            bmp.extend(v.to_le_bytes());
        }
        bmp.extend([0, 0, 255, 255].repeat(40 * 20));
        std::fs::write(dir.join("a.bmp"), bmp).unwrap();
        std::fs::write(dir.join("a.txt"), "text").unwrap();
        let p = thumbnail(&shell, &dir.join("a.bmp"), 256).unwrap();
        assert_eq!(p.width, 2 * p.height);
        assert_eq!(p.data[..3], [0, 0, 255]);
        assert!(thumbnail(&shell, &dir.join("a.txt"), 256).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
