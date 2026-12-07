#![allow(dead_code)]

use image::RgbImage;

#[derive(Clone)]
pub struct PdfPageSpec {
    pub width: i32,
    pub height: i32,
    pub rotate: i32,
    pub crop_box: Option<[i32; 4]>,
    pub lines: Vec<(i32, i32, String)>,
    pub jpeg: Option<(Vec<u8>, u32, u32)>,
}

impl PdfPageSpec {
    pub fn text(width: i32, height: i32, lines: &[&str]) -> Self {
        Self {
            width,
            height,
            rotate: 0,
            crop_box: Some([0, 0, width, height]),
            lines: lines
                .iter()
                .enumerate()
                .map(|(index, line)| (72, height - 72 - index as i32 * 20, (*line).to_string()))
                .collect(),
            jpeg: None,
        }
    }

    pub fn blank(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            rotate: 0,
            crop_box: None,
            lines: Vec::new(),
            jpeg: None,
        }
    }
}

pub fn build_pdf(pages: Vec<PdfPageSpec>) -> Vec<u8> {
    let page_count = pages.len();
    let has_text = pages.iter().any(|page| !page.lines.is_empty());
    let image_count = pages.iter().filter(|page| page.jpeg.is_some()).count();
    let first_page_object = 3;
    let image_object_base = first_page_object + page_count * 2;
    let font_object = image_object_base + image_count;
    let mut objects: Vec<(usize, Vec<u8>)> = Vec::new();
    let kids = (0..page_count)
        .map(|index| format!("{} 0 R", first_page_object + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    objects.push((1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()));
    objects.push((
        2,
        format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>").into_bytes(),
    ));
    if has_text {
        objects.push((
            font_object,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        ));
    }

    for (index, page) in pages.iter().enumerate() {
        let page_object = first_page_object + index * 2;
        let content_object = page_object + 1;
        let image_ordinal = pages[..index].iter().filter(|page| page.jpeg.is_some()).count();
        let image_reference = if page.jpeg.is_some() {
            format!(" /XObject << /Im0 {} 0 R >>", image_object_base + image_ordinal)
        } else {
            String::new()
        };
        let font_reference = if page.lines.is_empty() {
            String::new()
        } else {
            format!(" /Font << /F1 {font_object} 0 R >>")
        };
        let crop = page
            .crop_box
            .map(|box_| format!(" /CropBox [{} {} {} {}]", box_[0], box_[1], box_[2], box_[3]))
            .unwrap_or_default();
        let rotate = (page.rotate != 0)
            .then_some(format!(" /Rotate {}", page.rotate))
            .unwrap_or_default();
        objects.push((
            page_object,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}]{}{} /Resources <<{}{} >> /Contents {} 0 R >>",
                page.width, page.height, crop, rotate, font_reference, image_reference, content_object
            )
            .into_bytes(),
        ));

        let mut content = String::new();
        if let Some((_, width, height)) = &page.jpeg {
            content.push_str(&format!("q {} 0 0 {} 0 0 cm /Im0 Do Q\n", width, height));
        }
        for (x, y, text) in &page.lines {
            if page.rotate == 90 {
                content.push_str(&format!(
                    "BT /F1 12 Tf 0 1 -1 0 {x} {y} Tm <{}> Tj ET\n",
                    hex::encode(text)
                ));
            } else {
                content.push_str(&format!("BT /F1 12 Tf {x} {y} Td <{}> Tj ET\n", hex::encode(text)));
            }
        }
        let stream = content.into_bytes();
        let mut content_object_bytes = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
        content_object_bytes.extend_from_slice(&stream);
        content_object_bytes.extend_from_slice(b"endstream");
        objects.push((content_object, content_object_bytes));
    }

    let mut image_ordinal = 0_usize;
    for page in &pages {
        if let Some((jpeg, width, height)) = &page.jpeg {
            let mut object = format!(
                "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpeg.len()
            )
            .into_bytes();
            object.extend_from_slice(jpeg);
            object.extend_from_slice(b"\nendstream");
            objects.push((image_object_base + image_ordinal, object));
            image_ordinal += 1;
        }
    }

    objects.sort_by_key(|(number, _)| *number);
    let object_count = objects.iter().map(|(number, _)| *number).max().unwrap_or(0) + 1;
    let mut pdf = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = vec![0_usize; object_count];
    for (number, body) in objects {
        offsets[number] = pdf.len();
        pdf.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        pdf.extend_from_slice(&body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {object_count}\n").as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {object_count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    pdf
}

pub fn digital_pdf() -> Vec<u8> {
    build_pdf(vec![PdfPageSpec::text(
        612,
        792,
        &[
            "BPI Corporate Checking",
            "Statement Period 2026-11-01 to 2026-11-30",
            "Opening Balance 1,000.00",
            "Ending Balance 2,234.00",
            "2026-11-04 Coffee Supplier 1,234.00",
        ],
    )])
}

pub fn noise_jpeg(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((width * height * 3) as usize);
    let mut state = 0x9e3779b97f4a7c15_u64;
    for _ in 0..width * height * 3 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        pixels.push(state as u8);
    }
    let image = RgbImage::from_raw(width, height, pixels).expect("noise image dimensions");
    let mut jpeg = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut jpeg);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 25)
        .encode_image(&image)
        .expect("JPEG noise fixture");
    jpeg
}

fn solid_jpeg(width: u32, height: u32) -> Vec<u8> {
    let image = RgbImage::from_pixel(width, height, image::Rgb([238, 234, 226]));
    let mut jpeg = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut jpeg);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 80)
        .encode_image(&image)
        .expect("solid JPEG fixture");
    jpeg
}

pub fn noisy_image_pdf() -> Vec<u8> {
    let mut page = PdfPageSpec::blank(2000, 2000);
    page.jpeg = Some((noise_jpeg(2000, 2000), 2000, 2000));
    build_pdf(vec![page; 6])
}

pub fn scanned_pdf() -> Vec<u8> {
    let mut page = PdfPageSpec::blank(612, 792);
    page.jpeg = Some((solid_jpeg(612, 792), 612, 792));
    build_pdf(vec![page])
}
