//! A searchable download is an incremental update in memory. Format 1 keeps
//! plain text without positions. Ask Tesseract for its invisible Unicode text
//! layer, one rendered page at a time. Keep the original artwork byte for byte.

use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use lopdf::{
    Dictionary, Document, IncrementalDocument, LoadOptions, Object, ObjectId, Stream, dictionary,
};

use super::{Cancel, MAX_PAGES, Options, PAGE_TIMEOUT, Pdf, is_cancelled};
use crate::tools::{self, PDFTOTEXT};

// Leave room above the scanner's 128 MiB of JPEGs for PDF structure.
pub const MAX_INPUT: u64 = 132 << 20;
const MAX_LAYER: u64 = 2 << 20;

pub struct Export {
    pub original: Original,
    pub update: Vec<u8>,
    pub empty_pages: Vec<u32>,
}

// lopdf owns the original Vec and exposes it by reference. Keep that
// allocation as the first part of the download.
pub struct Original(IncrementalDocument);

impl AsRef<[u8]> for Original {
    fn as_ref(&self) -> &[u8] {
        self.0.get_prev_documents_bytes()
    }
}

// save_to writes the entire original before the update, counting its bytes
// for xref offsets. Only collect the suffix, even across split writes.
struct Update {
    skip: usize,
    limit: usize,
    bytes: Vec<u8>,
}

impl Write for Update {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.skip.min(data.len());
        self.skip -= n;
        if self.bytes.len() + data.len() - n > self.limit {
            return Err(io::Error::other(
                "Searchable PDF exceeds 132 MiB. Lower the quality or save fewer pages.",
            ));
        }
        self.bytes.extend_from_slice(&data[n..]);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Options {
    pub fn searchable(&self, pdf: &Path, cancel: Cancel) -> Result<Export> {
        ensure!(
            pdf.metadata()?.len() <= MAX_INPUT,
            "Searchable export supports PDFs up to 132 MiB"
        );
        let count = self.check_pdf(Pdf::file(pdf), cancel)?;
        self.add_layers(Some(pdf), std::fs::read(pdf)?, count, cancel)
    }

    /// Read back the finished PDF exactly as ingest will. Poppler ends each
    /// page (including empty ones) with a form feed. Keep those separators.
    pub fn searchable_scan(&self, bytes: Vec<u8>, cancel: Cancel) -> Result<(Export, String)> {
        ensure!(bytes.len() as u64 <= MAX_INPUT, "Scan exceeds 132 MiB");
        let count = self.check_pdf(Pdf::new(None, &bytes), cancel)?;
        let mut export = self.add_layers(None, bytes, count, cancel)?;
        let stdin = Path::new("-");
        let cmd = tools::text_command(&PDFTOTEXT, stdin).context("Install pdftotext (Poppler)")?;
        let out = tools::capture_with(
            cmd,
            "pdftotext",
            stdin,
            crate::extract::MAX_TEXT + 1,
            tools::TIMEOUT,
            &[export.original.as_ref(), &export.update],
            cancel,
        )
        .context("Could not read the searchable PDF")?;
        ensure!(
            !out.truncated,
            "Recognized text exceeds the 1 MiB indexing limit. Save fewer pages."
        );
        ensure!(out.success, "Could not read the searchable PDF");
        let text = String::from_utf8(out.stdout)?;
        let pages = text.strip_suffix('\x0c').context("Incomplete PDF text")?;
        ensure!(
            pages.split('\x0c').count() == count as usize,
            "Incomplete PDF text"
        );
        ensure!(
            !text.trim().is_empty(),
            "No text recognized. Check the languages and page orientation."
        );
        export.empty_pages = pages
            .split('\x0c')
            .enumerate()
            .filter(|(_, page)| page.trim().is_empty())
            .map(|(i, _)| i as u32 + 1)
            .collect();
        Ok((export, text))
    }

    fn check_pdf(&self, pdf: Pdf<'_>, cancel: Cancel) -> Result<u32> {
        let (count, _) = self
            .page_info(pdf, cancel)
            .context("pdfinfo could not read this PDF")?;
        ensure!(
            (1..=MAX_PAGES).contains(&count),
            "Searchable export supports 1–{MAX_PAGES} pages"
        );
        // The file might have been indexed without Poppler. Don't double text.
        let mut check = Command::new(PDFTOTEXT.path().context("Install pdftotext (Poppler)")?);
        check.args(["-q", "-nopgbrk"]).arg(pdf.path).arg("-");
        let text = tools::capture_with(
            check,
            "pdftotext",
            pdf.path,
            4096,
            tools::TIMEOUT,
            pdf.stdin.as_slice(),
            cancel,
        )
        .context("Could not run pdftotext")?;
        ensure!(
            !text.truncated && text.stdout.iter().all(u8::is_ascii_whitespace),
            "This PDF already has text. Use Download instead."
        );
        ensure!(text.success, "pdftotext could not check this PDF");

        ensure!(!is_cancelled(cancel), "Cancelled");
        Ok(count)
    }

    fn add_layers(
        &self,
        path: Option<&Path>,
        bytes: Vec<u8>,
        count: u32,
        cancel: Cancel,
    ) -> Result<Export> {
        let doc = Document::load_mem_with_options(
            &bytes,
            LoadOptions {
                strict: true,
                // Image XObjects stay in the original bytes. The update
                // only needs their references in the resource dictionaries.
                filter: Some(|id, object| {
                    if let Object::Stream(stream) = object
                        && stream.dict.get(b"Subtype").and_then(Object::as_name).ok()
                            == Some(b"Image")
                    {
                        return None;
                    }
                    Some((id, object.clone()))
                }),
                max_decompressed_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .map_err(|_| anyhow::anyhow!("Could not open this PDF for searchable export"))?;
        ensure!(
            !doc.was_encrypted() && !doc.is_encrypted(),
            "Encrypted PDFs cannot be exported with OCR"
        );
        ensure!(doc.max_id < 1_000_000, "Too many PDF objects");
        let pages: Vec<_> = doc.page_iter().take(count as usize + 1).collect();
        ensure!(
            pages.len() == count as usize,
            "Could not identify all PDF pages"
        );
        let mut copy = IncrementalDocument::create_from(bytes, doc);
        let mut empty_pages = Vec::new();
        for (i, id) in pages.into_iter().enumerate() {
            ensure!(!is_cancelled(cancel), "Cancelled");
            let number = i as u32 + 1;
            if !self
                .add_layer(&mut copy, id, path, number, cancel)
                .with_context(|| format!("Page {number}"))?
            {
                empty_pages.push(number);
            }
        }
        ensure!(
            empty_pages.len() < count as usize,
            "No text recognized. Check the languages and page orientation."
        );
        if let Some(pdf) = path {
            ensure!(pdf.is_file(), "The PDF was removed during export");
        }
        let mut update = Update {
            skip: copy.get_prev_documents_bytes().len(),
            limit: if path.is_none() {
                MAX_INPUT as usize - copy.get_prev_documents_bytes().len()
            } else {
                usize::MAX
            },
            bytes: Vec::new(),
        };
        copy.save_to(&mut update)?;
        ensure!(
            update.skip == 0 && !update.bytes.is_empty(),
            "Missing PDF update"
        );
        copy.new_document = Document::new();
        Ok(Export {
            original: Original(copy),
            update: update.bytes,
            empty_pages,
        })
    }

    fn add_layer(
        &self,
        copy: &mut IncrementalDocument,
        id: ObjectId,
        path: Option<&Path>,
        number: u32,
        cancel: Cancel,
    ) -> Result<bool> {
        let pdf = Pdf::new(path, copy.get_prev_documents_bytes());
        let doc = copy.get_prev_documents();
        let area = Area::read(doc, id)?;
        let png = self
            .render_page(
                pdf,
                number,
                Some((area.width(), area.height())),
                true,
                cancel,
            )
            .context("could not render the page")?;
        let mut cmd = Command::new(&self.tools.tesseract);
        cmd.env("OMP_THREAD_LIMIT", "1").args([
            "stdin",
            "stdout",
            "-l",
            &self.langs,
            "-c",
            "textonly_pdf=1",
            "-c",
            "tessedit_create_pdf=1",
        ]);
        let out = tools::capture_with(
            cmd,
            "tesseract",
            pdf.path,
            MAX_LAYER,
            PAGE_TIMEOUT,
            &[&png],
            cancel,
        )
        .filter(|o| o.success && !o.truncated)
        .context("Tesseract failed to create a text layer")?;
        let Some(layer) = text_form(&out.stdout, copy.new_document.max_id + 1, &area)? else {
            return Ok(false);
        };
        let form_id = layer.trailer.get(b"Root")?.as_reference()?;
        let (resources, name) = with_form(doc, id, form_id)?;
        // Prepend the isolated form before any scan transforms.
        let mut contents: Vec<_> = doc
            .get_page_contents(id)
            .into_iter()
            .map(Object::Reference)
            .collect();
        ensure!(!contents.is_empty(), "Missing page contents");
        copy.opt_clone_object_to_new_document(id)?;
        let update = &mut copy.new_document;
        update.max_id = layer.max_id;
        update.objects.extend(layer.objects);
        let call = Stream::new(Dictionary::new(), format!("q /{name} Do Q\n").into_bytes());
        contents.insert(0, update.add_object(call).into());
        let page = update.get_object_mut(id)?.as_dict_mut()?;
        page.set("Contents", contents);
        page.set("Resources", resources);
        Ok(true)
    }
}

// Copy shared or inherited resources onto this page alone. An inline
// image can be self-contained, with no resource dictionary or XObjects.
fn with_form(doc: &Document, page: ObjectId, form: ObjectId) -> Result<(Dictionary, String)> {
    let mut resources = inherited(doc, page, b"Resources")?
        .map(Object::as_dict)
        .transpose()?
        .cloned()
        .unwrap_or_default();
    let mut objects = match resources.remove(b"XObject") {
        None => Dictionary::new(),
        Some(Object::Dictionary(dict)) => dict,
        Some(value) => match doc.dereference(&value)?.1 {
            Object::Null => Dictionary::new(),
            object => object.as_dict()?.clone(),
        },
    };
    // Resource names are local to the page. Even an unused name in
    // this dictionary may match the one we would normally choose.
    let mut name = String::from("CastleOCR");
    let mut suffix = 0;
    while objects.has(name.as_bytes()) {
        suffix += 1;
        name = format!("CastleOCR{suffix}");
    }
    objects.set(name.as_bytes(), form);
    resources.set("XObject", objects);
    Ok((resources, name))
}

// Import only the form and its font dependencies. The layer's own page
// tree and document metadata have no place in the download.
fn text_form(bytes: &[u8], start: u32, area: &Area) -> Result<Option<Document>> {
    let mut layer = Document::load_mem(bytes)
        .map_err(|_| anyhow::anyhow!("Check Tesseract PDF support and pdf.ttf"))?;
    layer.renumber_objects_with(start);
    let page = layer.page_iter().next().context("Missing Tesseract page")?;
    let content = layer.get_page_content_with_limit(page, MAX_LAYER as usize)?;
    let ops = lopdf::content::Content::decode(&content)?.operations;
    ensure!(
        !ops.iter().any(|op| op.operator == "Do"),
        "Tesseract lacks text-only PDF support"
    );
    if !ops
        .iter()
        .any(|op| matches!(op.operator.as_str(), "TJ" | "Tj"))
    {
        return Ok(None);
    }
    let invisible = ops
        .iter()
        .any(|op| op.operator == "Tr" && matches!(op.operands.as_slice(), [Object::Integer(3)]));
    ensure!(invisible, "Tesseract did not produce invisible text");
    let bbox = layer.get_dictionary(page)?.get(b"MediaBox")?.clone();
    let [_, _, w, h] = rectangle(&layer, &bbox)?;
    ensure!(w > 0.0 && h > 0.0, "Invalid text layer dimensions");
    let resources = layer.get_dictionary(page)?.get(b"Resources")?.clone();
    let mut form = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "BBox" => bbox, "Resources" => resources,
            "Matrix" => area.matrix(w, h).map(Object::from).to_vec(),
        },
        content,
    );

    form.compress()?;
    let id = layer.add_object(form);
    layer.trailer = dictionary! { "Root" => id };
    layer.prune_objects();
    Ok(Some(layer))
}

fn inherited<'a>(doc: &'a Document, id: ObjectId, key: &[u8]) -> Result<Option<&'a Object>> {
    let mut node = doc.get_dictionary(id)?;
    for _ in 0..64 {
        if node.has(key) {
            // A null dictionary value is equivalent to an absent entry.
            let value = node.get_deref(key, doc)?;
            if !matches!(value, Object::Null) {
                return Ok(Some(value));
            }
        }
        if !node.has(b"Parent") {
            return Ok(None);
        }
        node = node.get_deref(b"Parent", doc)?.as_dict()?;
    }
    anyhow::bail!("Invalid PDF page tree")
}

// PDF rectangles specify opposite corners in either order. Poppler
// normalizes them before rendering, including for an offset CropBox.
fn rectangle(doc: &Document, obj: &Object) -> Result<[f64; 4]> {
    let [x1, y1, x2, y2] = obj.as_array()?.as_slice() else {
        anyhow::bail!("Invalid page box")
    };
    let number = |n| doc.dereference(n)?.1.as_float_f64();
    let (x1, y1, x2, y2) = (number(x1)?, number(y1)?, number(x2)?, number(y2)?);
    Ok([x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)])
}

struct Area {
    left: f64,
    bottom: f64,
    right: f64,
    top: f64,
    rotation: i64,
}

impl Area {
    fn read(doc: &Document, id: ObjectId) -> Result<Self> {
        let [mut left, mut bottom, mut right, mut top] = rectangle(
            doc,
            inherited(doc, id, b"MediaBox")?.context("Missing MediaBox")?,
        )?;
        if let Some(crop) = inherited(doc, id, b"CropBox")? {
            let [x, y, r, t] = rectangle(doc, crop)?;
            left = left.max(x);
            bottom = bottom.max(y);
            right = right.min(r);
            top = top.min(t);
        }
        let rotation = inherited(doc, id, b"Rotate")?
            .map(Object::as_i64)
            .transpose()?
            .unwrap_or(0)
            .rem_euclid(360);
        ensure!(
            rotation % 90 == 0
                && right > left
                && top > bottom
                && (right - left).max(top - bottom) <= 14400.,
            "Unsupported page size or rotation"
        );
        Ok(Self {
            left,
            bottom,
            right,
            top,
            rotation,
        })
    }

    fn width(&self) -> f64 {
        self.right - self.left
    }

    fn height(&self) -> f64 {
        self.top - self.bottom
    }

    // The raster already includes /Rotate. Undo it in PDF bottom-left
    // coordinates, mapping the text-only page onto the visible crop.
    fn matrix(&self, w: f64, h: f64) -> [f64; 6] {
        let (x, y) = (self.width(), self.height());
        match self.rotation {
            90 => [0., y / w, -x / h, 0., self.right, self.bottom],
            180 => [-x / w, 0., 0., -y / h, self.right, self.top],
            270 => [0., -y / w, x / h, 0., self.left, self.top],
            _ => [x / w, 0., 0., y / h, self.left, self.bottom],
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ocr::tests::real;
    use crate::store::tests::temp_dir;
    use crate::tools::{PDFTOPPM, tests::scanned_pdf};

    #[test]
    fn maps_displayed_corners_back_to_the_crop_for_every_quarter_turn() {
        for (rotation, origin, right, up) in [
            (0, (10., 20.), (310., 20.), (10., 220.)),
            (90, (310., 20.), (310., 220.), (10., 20.)),
            (180, (310., 220.), (10., 220.), (310., 20.)),
            (270, (10., 220.), (10., 20.), (310., 220.)),
        ] {
            let crop = Area {
                left: 10.,
                bottom: 20.,
                right: 310.,
                top: 220.,
                rotation,
            };
            let [a, b, c, d, x, y] = crop.matrix(400., 500.);
            assert_eq!((x, y), origin);
            assert_eq!((x + 400. * a, y + 400. * b), right);
            assert_eq!((x + 500. * c, y + 500. * d), up);
        }
    }

    #[test]
    fn scan_size_limit_includes_the_update() {
        let mut update = Update {
            skip: 4,
            limit: 2,
            bytes: Vec::new(),
        };
        update.write_all(b"scan12").unwrap();
        assert!(update.write_all(b"3").is_err());
        assert_eq!(update.bytes, b"12");
    }

    #[test]
    fn inline_images_need_no_existing_resources() {
        let mut doc = Document::new();
        for page in [
            dictionary! { "Type" => "Page" },
            dictionary! { "Type" => "Page", "Resources" => dictionary! { "XObject" => Object::Null } },
        ] {
            let id = doc.add_object(page);
            let form = doc.new_object_id();
            let (resources, name) = with_form(&doc, id, form).unwrap();
            let objects = resources.get(b"XObject").unwrap().as_dict().unwrap();
            assert_eq!(
                objects
                    .get(name.as_bytes())
                    .unwrap()
                    .as_reference()
                    .unwrap(),
                form
            );
        }
    }

    // One ordinary page, the same image on a smaller, rotated and cropped
    // page with inherited resources, then a blank page.
    pub(crate) fn mixed_scan(dir: &Path) -> std::path::PathBuf {
        let scan = scanned_pdf(dir, "Market Square").unwrap();
        let mut doc = Document::load_mem(&scan).unwrap();
        let width = doc.add_object(612);
        let page = doc.get_object_mut((3, 0)).unwrap().as_dict_mut().unwrap();
        page.set(
            "MediaBox",
            vec![width.into(), 792.into(), 0.into(), 0.into()],
        );
        page.set("CropBox", Object::Null);
        // The rotated page draws an image whose name our form would use.
        let resources = dictionary! { "XObject" => dictionary! { "CastleOCR" => (5,0) } };
        let draw = doc.add_object(Stream::new(
            Dictionary::new(),
            b"0 306 -396 0 408 24 cm /CastleOCR Do".to_vec(),
        ));
        let rotated = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => (2,0), "Rotate" => -270,
            "MediaBox" => vec![0.into(), 0.into(), 420.into(), 360.into()],
            "CropBox" => vec![408.into(), 330.into(), 12.into(), 24.into()],
            "Contents" => draw,
        });
        let blank = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => (2,0),
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        });
        let tree = doc.get_object_mut((2, 0)).unwrap().as_dict_mut().unwrap();
        tree.set("Resources", resources);
        tree.set("Kids", vec![(3, 0).into(), rotated.into(), blank.into()]);
        tree.set("Count", 3);
        let path = dir.join("mixed.pdf");
        doc.save(&path).unwrap();
        path
    }

    #[test]
    fn searchable_copy_preserves_pixels_and_locates_words_on_each_page() {
        let Some(options) = real() else { return };
        let dir = temp_dir("searchable");
        let pdf = mixed_scan(&dir);
        let export = options.searchable(&pdf, None).unwrap();
        assert_eq!(export.empty_pages, [3]);
        assert_eq!(export.original.as_ref(), std::fs::read(&pdf).unwrap());
        assert!(export.update.len() < export.original.as_ref().len());
        let copy = dir.join("copy.pdf");
        std::fs::write(&copy, [export.original.as_ref(), &export.update].concat()).unwrap();

        let render = |path: &Path, number: &str| {
            let image = Command::new(PDFTOPPM.path().unwrap())
                .args(["-singlefile", "-r", "72", "-f", number, "-l", number])
                .arg(path)
                .output()
                .unwrap();
            assert!(image.status.success() && !image.stdout.is_empty());
            image.stdout
        };
        for page in ["1", "2", "3"] {
            assert!(
                render(&pdf, page) == render(&copy, page),
                "page {page} changed"
            );
        }
        let text = tools::extract_text(&PDFTOTEXT, &copy, 4096).unwrap();
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["Market", "Square", "Market", "Square"]
        );
        let bbox = Command::new(PDFTOTEXT.path().unwrap())
            .args(["-bbox", "-cropbox"])
            .arg(&copy)
            .arg("-")
            .output()
            .unwrap();
        let bbox = String::from_utf8(bbox.stdout).unwrap();
        let positions: Vec<_> = bbox
            .lines()
            .filter(|line| line.contains(">Market<"))
            .map(|line| {
                let coord = |name| {
                    line.split_once(name)
                        .unwrap()
                        .1
                        .split('"')
                        .nth(1)
                        .unwrap()
                        .parse::<f64>()
                        .unwrap()
                };
                (coord("xMin="), coord("yMax="))
            })
            .collect();
        for ((x, y), expected) in positions.iter().zip([72., 36.]) {
            assert!(
                (x - expected).abs() < 6. && (y - expected).abs() < 6.,
                "{positions:?}"
            );
        }
        assert_eq!(positions.len(), 2);
        assert!(
            options
                .searchable(&copy, None)
                .err()
                .unwrap()
                .to_string()
                .contains("already has text")
        );
    }

    #[test]
    fn no_searchable_copy_of_a_blank_scan() {
        let Some(options) = real() else { return };
        let dir = temp_dir("searchable-blank");
        let pdf = dir.join("blank.pdf");
        std::fs::write(&pdf, scanned_pdf(&dir, "").unwrap()).unwrap();
        let err = options.searchable(&pdf, None).err().unwrap();
        assert!(err.to_string().contains("No text recognized"), "{err:#}");
    }

    #[test]
    fn failed_second_page_aborts_the_download() {
        let Some(mut options) = real() else { return };
        let dir = temp_dir("searchable-failure");
        let pdf = mixed_scan(&dir);
        let fake = dir.join("render");
        crate::test_script::write_script(
            &fake,
            &format!(
                "#!/bin/sh\ncase \" $* \" in *' -f 2 '*) exit 1;; esac\nexec '{}' \"$@\"\n",
                options.tools.pdftoppm.display()
            ),
        );
        options.tools.pdftoppm = fake;
        let err = options.searchable(&pdf, None).err().unwrap();
        assert_eq!(format!("{err:#}"), "Page 2: could not render the page");
    }
}
