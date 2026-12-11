//! Poppler-backed PDF preparation. Poppler parses the untrusted PDF in a
//! short-lived process; Rust validates every byte and coordinate it accepts.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Semaphore, SemaphorePermit};

use super::{MAX_IMAGE_BYTES, NormalizedImage, normalize_image};

pub const MAX_PDF_PAGES: usize = 10;
const MAX_TSV_BYTES: usize = 8 * 1024 * 1024;
const MAX_TSV_WORDS: usize = 100_000;
const MAX_TSV_WORD_BYTES: usize = 2_048;
const MAX_PAGE_OUTPUT_BYTES: u64 = 12 * 1024 * 1024;
const MAX_TOTAL_OUTPUT_BYTES: u64 = 60 * 1024 * 1024;
const MAX_PROCESS_MEMORY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PROCESS_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PROCESS_OUTPUT_BYTES: usize = 64 * 1024;
const RUNTIME_UNAVAILABLE_PREFIX: &str = "PDF runtime unavailable:";
const RUNTIME_UNSUPPORTED_PREFIX: &str = "PDF runtime unsupported:";
const PDFINFO_TIMEOUT: Duration = Duration::from_secs(10);
const PDFTEXT_TIMEOUT: Duration = Duration::from_secs(20);
const PDFPPM_TIMEOUT: Duration = Duration::from_secs(45);
const PREPARATION_WAIT: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_PREPARATIONS: usize = 2;

static PDF_PREPARATION_SLOTS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_PREPARATIONS);

#[derive(Debug, Clone)]
pub struct PreparedPdf {
    pub pages: Vec<NormalizedImage>,
    pub text: PdfText,
}

#[derive(Debug, Clone)]
pub struct PdfText {
    pub pages: Vec<PdfTextPage>,
    pub has_text_layer: bool,
}

impl PdfText {
    pub fn plain_text(&self) -> String {
        self.pages
            .iter()
            .flat_map(|page| page.lines.iter().map(|line| line.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone)]
pub struct PdfTextPage {
    pub index: i32,
    pub width_points: f64,
    pub height_points: f64,
    pub lines: Vec<PdfTextLine>,
}

#[derive(Debug, Clone)]
pub struct PdfTextLine {
    pub bbox_points: [f64; 4],
    pub text: String,
}

#[derive(Debug, Clone)]
struct PdfInfo {
    page_count: usize,
    pages: Vec<PdfPageGeometry>,
}

#[derive(Debug, Clone, Copy)]
struct PdfPageGeometry {
    width: f64,
    height: f64,
    rotation: i32,
}

impl PdfPageGeometry {
    fn effective_size(self) -> (f64, f64) {
        if self.rotation.rem_euclid(180) == 90 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

struct PdfTempDir {
    path: PathBuf,
}

impl PdfTempDir {
    fn new() -> laravel::Result<Self> {
        let base = std::env::temp_dir();
        for _ in 0..16 {
            let path = base.join(format!("books-pdf-{}", laravel::str::uuid()));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(laravel::Error::msg("Couldn't create a private PDF workspace"))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for PdfTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub async fn prepare_pdf(bytes: &[u8]) -> laravel::Result<PreparedPdf> {
    let (temp, input, info, _permit) = start_pdf(bytes).await?;
    let text = extract_text_layer(&input, &info).await?;
    let pages = rasterize_pages(&input, &temp, info.page_count).await?;
    Ok(PreparedPdf { pages, text })
}

pub async fn read_text_layer(bytes: &[u8]) -> laravel::Result<PdfText> {
    let (_temp, input, info, _permit) = start_pdf(bytes).await?;
    extract_text_layer(&input, &info).await
}

/// Reads optional metadata for the legacy manual path. Runtime availability
/// problems degrade to no PDF text, while malformed input/output still fails.
pub async fn read_text_layer_for_manual_metadata(bytes: &[u8]) -> laravel::Result<Option<PdfText>> {
    match read_text_layer(bytes).await {
        Ok(text) => Ok(Some(text)),
        Err(error) if is_runtime_availability_error(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn is_runtime_availability_error(error: &laravel::Error) -> bool {
    let message = error.to_string();
    message.starts_with(RUNTIME_UNAVAILABLE_PREFIX) || message.starts_with(RUNTIME_UNSUPPORTED_PREFIX)
}

fn runtime_unavailable(message: impl std::fmt::Display) -> laravel::Error {
    laravel::Error::msg(format!("{RUNTIME_UNAVAILABLE_PREFIX} {message}"))
}

fn runtime_unsupported(message: impl std::fmt::Display) -> laravel::Error {
    laravel::Error::msg(format!("{RUNTIME_UNSUPPORTED_PREFIX} {message}"))
}

async fn validate_poppler_runtime() -> laravel::Result<()> {
    validate_poppler_runtime_with("pdfinfo", "pdftotext", "pdftoppm").await
}

async fn validate_poppler_runtime_with(pdfinfo: &str, pdftotext: &str, pdftoppm: &str) -> laravel::Result<()> {
    let info_help = utility_output(pdfinfo, &["-h"], "pdfinfo help").await?;
    let text_help = utility_output(pdftotext, &["-h"], "pdftotext help").await?;
    let ppm_help = utility_output(pdftoppm, &["-h"], "pdftoppm help").await?;
    let info_usage = combined_output(&info_help);
    let text_usage = combined_output(&text_help);
    let ppm_usage = combined_output(&ppm_help);

    if !text_help.status.success() || !usage_has_flag(&text_usage, "-tsv") {
        return Err(runtime_unsupported(
            "pdftotext does not support -tsv; install Poppler 22.05 or newer (24.02.0 is the verified runtime)",
        ));
    }
    if !info_help.status.success() || !usage_has_flag(&info_usage, "-f") || !usage_has_flag(&info_usage, "-l") {
        return Err(runtime_unsupported(
            "pdfinfo does not support the required -f and -l page-range flags",
        ));
    }
    if !ppm_help.status.success() || !usage_has_flag(&ppm_usage, "-cropbox") || !usage_has_flag(&ppm_usage, "-scale-to")
    {
        return Err(runtime_unsupported(
            "pdftoppm does not support the required -cropbox and -scale-to flags",
        ));
    }

    let versions = [
        (pdfinfo, parse_poppler_version(&info_usage)),
        (pdftotext, parse_poppler_version(&text_usage)),
        (pdftoppm, parse_poppler_version(&ppm_usage)),
    ];
    let mut parsed_versions = Vec::new();
    for (program, version) in versions {
        let Some(version) = version else {
            return Err(runtime_unsupported(format!(
                "{program} did not report a parseable Poppler version"
            )));
        };
        parsed_versions.push((program, version));
    }
    let text_version = parsed_versions[1].1;
    if text_version < (22, 5, 0) {
        return Err(runtime_unsupported(format!(
            "pdftotext is Poppler {}.{}.{}, but -tsv requires 22.05.0 or newer",
            text_version.0, text_version.1, text_version.2
        )));
    }
    let first_version = parsed_versions[0].1;
    if parsed_versions.iter().any(|(_, version)| *version != first_version) {
        return Err(runtime_unsupported(
            "pdfinfo, pdftotext, and pdftoppm report mismatched Poppler versions",
        ));
    }
    Ok(())
}

async fn utility_output(program: &str, args: &[&str], label: &str) -> laravel::Result<ProcessOutput> {
    let mut command = limited_command(program);
    for arg in args {
        command.arg(arg);
    }
    run_command(command, Duration::from_secs(5), label).await
}

fn combined_output(output: &ProcessOutput) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn usage_has_flag(output: &str, flag: &str) -> bool {
    output
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .any(|token| token == flag)
}

fn parse_poppler_version(output: &str) -> Option<(u32, u32, u32)> {
    output.lines().find_map(|line| {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let index = tokens.iter().position(|token| *token == "version")?;
        let mut parts = tokens.get(index + 1)?.split('.');
        Some((
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
        ))
    })
}

async fn start_pdf(bytes: &[u8]) -> laravel::Result<(PdfTempDir, PathBuf, PdfInfo, SemaphorePermit<'static>)> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(laravel::Error::msg("PDF files must be 15 MB or smaller"));
    }
    let permit = match tokio::time::timeout(PREPARATION_WAIT, PDF_PREPARATION_SLOTS.acquire()).await {
        Ok(Ok(permit)) => permit,
        _ => {
            return Err(laravel::Error::msg(
                "PDF preparation is busy; retry the upload in a few seconds",
            ));
        }
    };
    validate_poppler_runtime().await?;
    let temp = PdfTempDir::new()?;
    let input = temp.path("input.pdf");
    tokio::fs::write(&input, bytes).await?;
    let info = inspect_pdf(&input).await?;
    Ok((temp, input, info, permit))
}

async fn inspect_pdf(input: &Path) -> laravel::Result<PdfInfo> {
    let mut command = limited_command("pdfinfo");
    command
        .arg("-f")
        .arg("1")
        .arg("-l")
        .arg((MAX_PDF_PAGES + 1).to_string())
        .arg(input);
    let output = run_command(command, PDFINFO_TIMEOUT, "PDF inspection").await?;
    if output.stdout_truncated || output.stderr_truncated {
        return Err(laravel::Error::msg(
            "PDF inspection output exceeds the diagnostic limit",
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    if !output.status.success() {
        if stderr.contains("password") || stderr.contains("encrypted") {
            return Err(laravel::Error::msg(
                "The PDF is password-protected; remove the password and upload it again",
            ));
        }
        if stderr.contains("invalid page count 0") || stderr.contains("last page (0)") {
            return Err(laravel::Error::msg("The PDF contains no pages"));
        }
        return Err(laravel::Error::msg("The PDF is malformed or cannot be opened"));
    }
    parse_pdfinfo(&stdout)
}

async fn extract_text_layer(input: &Path, info: &PdfInfo) -> laravel::Result<PdfText> {
    extract_text_layer_with(input, info, "pdftotext").await
}

async fn extract_text_layer_with(input: &Path, info: &PdfInfo, pdftotext: &str) -> laravel::Result<PdfText> {
    let output_path = input.with_file_name("text.tsv");
    let mut command = limited_command(pdftotext);
    command
        .arg("-tsv")
        .arg("-cropbox")
        .arg("-r")
        .arg("72")
        .arg(input)
        .arg(&output_path);
    let output = run_command(command, PDFTEXT_TIMEOUT, "PDF text extraction").await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
        if stderr.contains("password") || stderr.contains("encrypted") {
            return Err(laravel::Error::msg(
                "The PDF is password-protected; remove the password and upload it again",
            ));
        }
        let truncated = if output.stdout_truncated || output.stderr_truncated {
            "; diagnostics truncated"
        } else {
            ""
        };
        return Err(laravel::Error::msg(format!(
            "The PDF text layer could not be extracted (pdftotext exited with {}{truncated})",
            output.status
        )));
    }
    let metadata = tokio::fs::metadata(&output_path)
        .await
        .map_err(|_| laravel::Error::msg("The PDF text extraction did not produce output"))?;
    if metadata.len() > MAX_TSV_BYTES as u64 {
        return Err(laravel::Error::msg(
            "The PDF text layer exceeds the extraction output limit",
        ));
    }
    let raw = tokio::fs::read(&output_path).await?;
    if raw.len() > MAX_TSV_BYTES {
        return Err(laravel::Error::msg(
            "The PDF text layer exceeds the extraction output limit",
        ));
    }
    let tsv = String::from_utf8(raw).map_err(|_| laravel::Error::msg("The PDF text layer is not valid UTF-8"))?;
    let pages = parse_tsv(&tsv, info)?;
    let has_text_layer = pages.iter().any(|page| !page.lines.is_empty());
    Ok(PdfText { pages, has_text_layer })
}

async fn rasterize_pages(input: &Path, temp: &PdfTempDir, page_count: usize) -> laravel::Result<Vec<NormalizedImage>> {
    let prefix = temp.path("render");
    let mut command = limited_command("pdftoppm");
    command
        .arg("-png")
        .arg("-cropbox")
        .arg("-scale-to")
        .arg("2000")
        .arg(input)
        .arg(&prefix);
    let output = run_command(command, PDFPPM_TIMEOUT, "PDF rasterization").await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
        if stderr.contains("password") || stderr.contains("encrypted") {
            return Err(laravel::Error::msg(
                "The PDF is password-protected; remove the password and upload it again",
            ));
        }
        let truncated = if output.stdout_truncated || output.stderr_truncated {
            "; diagnostics truncated"
        } else {
            ""
        };
        return Err(laravel::Error::msg(format!(
            "The PDF pages could not be rasterized{truncated}"
        )));
    }

    let mut rendered = Vec::new();
    let mut entries = tokio::fs::read_dir(&temp.path).await?;
    while let Some(entry) = entries.next_entry().await? {
        let filename = entry.file_name().to_string_lossy().to_string();
        let Some(number) = filename
            .strip_prefix("render-")
            .and_then(|stem| stem.strip_suffix(".png"))
            .and_then(|number| number.parse::<usize>().ok())
        else {
            continue;
        };
        rendered.push((number, entry.path()));
    }
    rendered.sort_by_key(|(number, _)| *number);
    if rendered.len() != page_count
        || rendered
            .iter()
            .enumerate()
            .any(|(index, (number, _))| *number != index + 1)
    {
        return Err(laravel::Error::msg("PDF rasterization produced incomplete pages"));
    }

    let mut pages = Vec::with_capacity(page_count);
    let mut total_bytes = 0_u64;
    let mut total_normalized_bytes = 0_u64;
    for (_, path) in rendered {
        let metadata = tokio::fs::metadata(&path).await?;
        total_bytes = total_bytes.saturating_add(metadata.len());
        if metadata.len() > MAX_PAGE_OUTPUT_BYTES || total_bytes > MAX_TOTAL_OUTPUT_BYTES {
            return Err(laravel::Error::msg("The rasterized PDF exceeds the image output limit"));
        }
        let raw = tokio::fs::read(&path).await?;
        let page = normalize_image(&raw)
            .map_err(|_| laravel::Error::msg("PDF rasterization produced an unreadable page image"))?;
        total_normalized_bytes = total_normalized_bytes.saturating_add(page.png.len() as u64);
        if page.png.len() as u64 > MAX_PAGE_OUTPUT_BYTES || total_normalized_bytes > MAX_TOTAL_OUTPUT_BYTES {
            return Err(laravel::Error::msg("The rasterized PDF exceeds the image output limit"));
        }
        if page.width == 0 || page.height == 0 || page.width > 2000 || page.height > 2000 {
            return Err(laravel::Error::msg("PDF rasterization produced invalid page geometry"));
        }
        pages.push(page);
    }
    Ok(pages)
}

fn empty_text_pages(info: &PdfInfo) -> Vec<PdfTextPage> {
    info.pages
        .iter()
        .enumerate()
        .map(|(index, geometry)| {
            let (width, height) = geometry.effective_size();
            PdfTextPage {
                index: index as i32,
                width_points: width,
                height_points: height,
                lines: Vec::new(),
            }
        })
        .collect()
}

fn parse_pdfinfo(stdout: &str) -> laravel::Result<PdfInfo> {
    let mut page_count = None;
    let mut encrypted = false;
    let mut sizes = BTreeMap::new();
    let mut rotations = BTreeMap::new();

    for line in stdout.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if let Some(value) = line.strip_prefix("Pages:") {
            page_count = value.trim().parse::<usize>().ok();
        } else if let Some(value) = line.strip_prefix("Encrypted:") {
            encrypted = value.trim_start().to_ascii_lowercase().starts_with("yes");
        } else if tokens.len() >= 6 && tokens[0] == "Page" && tokens[2] == "size:" {
            let page = tokens[1].parse::<usize>().ok();
            let width = tokens[3].parse::<f64>().ok();
            let height = tokens[5].parse::<f64>().ok();
            if let (Some(page), Some(width), Some(height)) = (page, width, height) {
                sizes.insert(page, (width, height));
            }
        } else if tokens.len() >= 4
            && tokens[0] == "Page"
            && tokens[2] == "rot:"
            && let (Ok(page), Ok(rotation)) = (tokens[1].parse::<usize>(), tokens[3].parse::<i32>())
        {
            rotations.insert(page, rotation);
        }
    }

    if encrypted {
        return Err(laravel::Error::msg(
            "The PDF is password-protected; remove the password and upload it again",
        ));
    }
    let page_count = page_count.ok_or_else(|| laravel::Error::msg("The PDF page count cannot be read"))?;
    if page_count == 0 {
        return Err(laravel::Error::msg("The PDF contains no pages"));
    }
    if page_count > MAX_PDF_PAGES {
        return Err(laravel::Error::msg(format!(
            "PDF statements are limited to {MAX_PDF_PAGES} pages"
        )));
    }

    let mut pages = Vec::with_capacity(page_count);
    for page in 1..=page_count {
        let Some((width, height)) = sizes.get(&page).copied() else {
            return Err(laravel::Error::msg("The PDF page geometry cannot be read"));
        };
        if !width.is_finite()
            || !height.is_finite()
            || width <= 0.0
            || height <= 0.0
            || width > 20_000.0
            || height > 20_000.0
        {
            return Err(laravel::Error::msg("The PDF has invalid page geometry"));
        }
        pages.push(PdfPageGeometry {
            width,
            height,
            rotation: rotations.get(&page).copied().unwrap_or(0),
        });
    }
    Ok(PdfInfo { page_count, pages })
}

#[derive(Debug)]
struct Word {
    word_num: usize,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    text: String,
}

fn parse_tsv(tsv: &str, info: &PdfInfo) -> laravel::Result<Vec<PdfTextPage>> {
    if tsv.len() > MAX_TSV_BYTES {
        return Err(laravel::Error::msg(
            "The PDF text layer exceeds the extraction output limit",
        ));
    }
    let mut rows = tsv.lines();
    let Some(header) = rows.next() else {
        return Ok(empty_text_pages(info));
    };
    if header != "level\tpage_num\tpar_num\tblock_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext" {
        return Err(laravel::Error::msg("The PDF text layer has an unexpected shape"));
    }

    let mut words: BTreeMap<(usize, usize, usize, usize), Vec<Word>> = BTreeMap::new();
    let mut word_count = 0_usize;
    for row in rows {
        if row.is_empty() {
            continue;
        }
        let columns: Vec<&str> = row.split('\t').collect();
        if columns.len() != 12 {
            return Err(laravel::Error::msg("The PDF text layer has malformed rows"));
        }
        if columns[0] != "5" {
            continue;
        }
        word_count += 1;
        if word_count > MAX_TSV_WORDS {
            return Err(laravel::Error::msg("The PDF text layer exceeds the word limit"));
        }
        let numeric: laravel::Result<Vec<f64>> = columns[1..11]
            .iter()
            .map(|raw| {
                raw.parse::<f64>()
                    .map_err(|_| laravel::Error::msg("The PDF text layer has invalid coordinates"))
            })
            .collect();
        let numeric = numeric?;
        if !numeric.iter().all(|value| value.is_finite()) {
            return Err(laravel::Error::msg("The PDF text layer has invalid coordinates"));
        }
        if numeric[..5]
            .iter()
            .any(|value| *value < 0.0 || value.fract() != 0.0 || *value > 1_000_000.0)
        {
            return Err(laravel::Error::msg("The PDF text layer has invalid row coordinates"));
        }
        let page = numeric[0] as usize;
        if page == 0 || page > info.page_count {
            return Err(laravel::Error::msg("The PDF text layer references an invalid page"));
        }
        let text = columns[11];
        if text.len() > MAX_TSV_WORD_BYTES {
            return Err(laravel::Error::msg("The PDF text layer has an oversized word"));
        }
        if text.is_empty() {
            continue;
        }
        let left = numeric[5];
        let top = numeric[6];
        let width = numeric[7];
        let height = numeric[8];
        if left.abs() > 20_000.0
            || top.abs() > 20_000.0
            || width < 0.0
            || height < 0.0
            || width > 20_000.0
            || height > 20_000.0
        {
            return Err(laravel::Error::msg("The PDF text layer has invalid word geometry"));
        }
        words
            .entry((page, numeric[1] as usize, numeric[2] as usize, numeric[3] as usize))
            .or_default()
            .push(Word {
                word_num: numeric[4] as usize,
                left,
                top,
                right: left + width,
                bottom: top + height,
                text: text.to_string(),
            });
    }

    let mut pages = empty_text_pages(info);
    for ((page, _, _, _), mut line_words) in words {
        line_words.sort_by_key(|word| word.word_num);
        let left = line_words
            .iter()
            .fold(f64::INFINITY, |value, word| value.min(word.left));
        let top = line_words.iter().fold(f64::INFINITY, |value, word| value.min(word.top));
        let right = line_words
            .iter()
            .fold(f64::NEG_INFINITY, |value, word| value.max(word.right));
        let bottom = line_words
            .iter()
            .fold(f64::NEG_INFINITY, |value, word| value.max(word.bottom));
        let text = line_words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if text.len() > 8 * MAX_TSV_WORD_BYTES {
            return Err(laravel::Error::msg("The PDF text layer has an oversized line"));
        }
        pages[page - 1].lines.push(PdfTextLine {
            bbox_points: [left, top, right, bottom],
            text,
        });
    }
    for page in &mut pages {
        page.lines.sort_by(|a, b| {
            a.bbox_points[1]
                .partial_cmp(&b.bbox_points[1])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    a.bbox_points[0]
                        .partial_cmp(&b.bbox_points[0])
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
    }
    Ok(pages)
}

fn limited_command(program: &str) -> Command {
    let mut command = Command::new(program);
    // Poppler parses attacker-controlled input and must not inherit application secrets.
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear()
        .env("LC_ALL", "C");
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    #[cfg(unix)]
    unsafe {
        command.pre_exec(apply_process_limits);
    }
    command
}

#[cfg(unix)]
fn apply_process_limits() -> io::Result<()> {
    let memory = libc::rlimit {
        rlim_cur: MAX_PROCESS_MEMORY_BYTES,
        rlim_max: MAX_PROCESS_MEMORY_BYTES,
    };
    let file_size = libc::rlimit {
        rlim_cur: MAX_PROCESS_FILE_BYTES,
        rlim_max: MAX_PROCESS_FILE_BYTES,
    };
    let cpu = libc::rlimit {
        rlim_cur: 60,
        rlim_max: 60,
    };
    unsafe {
        if libc::setrlimit(libc::RLIMIT_AS, &memory) != 0
            || libc::setrlimit(libc::RLIMIT_FSIZE, &file_size) != 0
            || libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[derive(Debug)]
struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

async fn read_bounded<R>(mut reader: R) -> io::Result<(Vec<u8>, bool)>
where
    R: AsyncRead + Unpin,
{
    let mut output = Vec::new();
    let mut truncated = false;
    let mut chunk = [0_u8; 8192];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return Ok((output, truncated));
        }
        let capacity = MAX_PROCESS_OUTPUT_BYTES.saturating_sub(output.len());
        let kept = read.min(capacity);
        output.extend_from_slice(&chunk[..kept]);
        truncated |= kept < read;
    }
}

async fn finish_bounded_output(
    task: tokio::task::JoinHandle<io::Result<(Vec<u8>, bool)>>,
    label: &str,
    stream: &str,
) -> laravel::Result<(Vec<u8>, bool)> {
    match tokio::time::timeout(Duration::from_secs(2), task).await {
        Ok(Ok(Ok(output))) => Ok(output),
        Ok(Ok(Err(error))) => Err(laravel::Error::msg(format!(
            "{label} {stream} could not be read: {error}"
        ))),
        Ok(Err(error)) => Err(laravel::Error::msg(format!("{label} {stream} reader failed: {error}"))),
        Err(_) => Err(laravel::Error::msg(format!("{label} {stream} reader did not finish"))),
    }
}

async fn run_command(mut command: Command, timeout: Duration, label: &str) -> laravel::Result<ProcessOutput> {
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(runtime_unavailable(format!("{label} is unavailable on this server")));
        }
        Err(error) => {
            return Err(runtime_unavailable(format!("{label} could not start: {error}")));
        }
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| laravel::Error::msg(format!("{label} stdout was not captured")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| laravel::Error::msg(format!("{label} stderr was not captured")))?;
    let stdout_task = tokio::spawn(read_bounded(stdout));
    let stderr_task = tokio::spawn(read_bounded(stderr));

    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            return Err(laravel::Error::msg(format!(
                "{label} exit status could not be read: {error}"
            )));
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(runtime_unavailable(format!("{label} timed out")));
        }
    };
    let (stdout, stdout_truncated) = finish_bounded_output(stdout_task, label, "stdout").await?;
    let (stderr, stderr_truncated) = finish_bounded_output(stderr_task, label, "stderr").await?;
    Ok(ProcessOutput {
        status,
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
    })
}

pub fn normalized_bbox(bbox_points: [f64; 4], width_points: f64, height_points: f64) -> Option<[i32; 4]> {
    if !width_points.is_finite()
        || !height_points.is_finite()
        || width_points <= 0.0
        || height_points <= 0.0
        || !bbox_points.iter().all(|value| value.is_finite())
    {
        return None;
    }
    let [x0, y0, x1, y1] = bbox_points;
    if x1 <= x0 || y1 <= y0 || x1 < 0.0 || y1 < 0.0 || x0 > width_points || y0 > height_points {
        return None;
    }
    let x0 = x0.clamp(0.0, width_points);
    let y0 = y0.clamp(0.0, height_points);
    let x1 = x1.clamp(0.0, width_points);
    let y1 = y1.clamp(0.0, height_points);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let xmin = (x0 / width_points * 1000.0).floor() as i32;
    let xmax = (x1 / width_points * 1000.0).ceil() as i32;
    let ymin = (y0 / height_points * 1000.0).floor() as i32;
    let ymax = (y1 / height_points * 1000.0).ceil() as i32;
    let bbox = [
        ymin.clamp(0, 1000),
        xmin.clamp(0, 1000),
        ymax.clamp(0, 1000),
        xmax.clamp(0, 1000),
    ];
    (bbox[0] < bbox[2] && bbox[1] < bbox[3]).then_some(bbox)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn normalized_bbox_stays_in_scale(
            width in 1.0_f64..20_000.0,
            height in 1.0_f64..20_000.0,
            x0_ratio in 0.0_f64..0.99,
            x1_ratio in 0.01_f64..1.0,
            y0_ratio in 0.0_f64..0.99,
            y1_ratio in 0.01_f64..1.0,
        ) {
            let x0 = width * x0_ratio.min(x1_ratio);
            let x1 = width * x0_ratio.max(x1_ratio);
            let y0 = height * y0_ratio.min(y1_ratio);
            let y1 = height * y0_ratio.max(y1_ratio);
            if x1 > x0 && y1 > y0 {
                let bbox = normalized_bbox([x0, y0, x1, y1], width, height).unwrap();
                prop_assert!(bbox[0] < bbox[2]);
                prop_assert!(bbox[1] < bbox[3]);
                prop_assert!(bbox.iter().all(|value| (0..=1000).contains(value)));
            }
        }
    }

    fn one_page_info() -> PdfInfo {
        PdfInfo {
            page_count: 1,
            pages: vec![PdfPageGeometry {
                width: 612.0,
                height: 792.0,
                rotation: 0,
            }],
        }
    }

    #[test]
    fn malformed_tsv_is_rejected_not_panicked() {
        let info = one_page_info();
        for input in [
            "",
            "garbage",
            "level\tpage_num\tpar_num\tblock_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\t1",
            "level\tpage_num\tpar_num\tblock_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\tNaN\t0\t0\t0\t0\t0\t0\t1\t1\t100\tx",
        ] {
            let _ = parse_tsv(input, &info);
        }
    }

    proptest! {
        #[test]
        fn structured_tsv_rows_never_panic(
            numeric in proptest::collection::vec(any::<f64>(), 10),
            word in "[A-Za-z0-9,.-]{0,64}",
        ) {
            let row = format!(
                "5\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                numeric[0], numeric[1], numeric[2], numeric[3], numeric[4], numeric[5],
                numeric[6], numeric[7], numeric[8], numeric[9], word
            );
            let input = format!(
                "level\tpage_num\tpar_num\tblock_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n{row}"
            );
            let _ = parse_tsv(&input, &one_page_info());
        }
    }

    #[test]
    fn tsv_rows_cluster_into_ordered_union_boxes() {
        let input = concat!(
            "level\tpage_num\tpar_num\tblock_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
            "5\t1\t0\t0\t0\t1\t50\t100\t20\t10\t100\tSupplier\n",
            "5\t1\t0\t0\t0\t0\t10\t101\t30\t11\t100\tCoffee\n",
            "5\t1\t0\t0\t1\t0\t10\t130\t30\t11\t100\tNext\n",
        );
        let pages = parse_tsv(input, &one_page_info()).unwrap();
        assert_eq!(pages[0].lines.len(), 2);
        assert_eq!(pages[0].lines[0].text, "Coffee Supplier");
        assert_eq!(pages[0].lines[0].bbox_points, [10.0, 100.0, 70.0, 112.0]);
        assert_eq!(pages[0].lines[1].text, "Next");
    }

    #[test]
    fn rotated_pages_swap_effective_geometry() {
        let rotated = PdfPageGeometry {
            width: 612.0,
            height: 792.0,
            rotation: 90,
        };
        assert_eq!(rotated.effective_size(), (792.0, 612.0));
        assert_eq!(
            PdfPageGeometry {
                rotation: 270,
                ..rotated
            }
            .effective_size(),
            (792.0, 612.0)
        );
    }

    #[test]
    fn missing_poppler_binary_is_an_explicit_startup_failure() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let command = limited_command("books-definitely-missing-poppler-binary");
            let error = run_command(command, Duration::from_millis(100), "PDF inspection")
                .await
                .expect_err("a missing runtime binary must fail explicitly");
            assert!(error.to_string().contains("unavailable on this server"));
        });
    }

    #[test]
    fn preparation_slots_are_capped() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let first = PDF_PREPARATION_SLOTS.acquire().await.expect("first slot");
            let second = PDF_PREPARATION_SLOTS.acquire().await.expect("second slot");
            let result = start_pdf(b"not a pdf").await;
            let error = result
                .err()
                .expect("a third preparation must not start while both slots are held");
            assert!(error.to_string().contains("busy"));
            drop(first);
            drop(second);
        });
    }

    #[test]
    fn process_timeout_is_explicit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut command = limited_command("sleep");
            command.arg("2");
            let error = run_command(command, Duration::from_millis(10), "timeout fixture")
                .await
                .expect_err("the long-running process must time out");
            assert!(error.to_string().contains("timed out"));
        });
    }

    fn write_executable(temp: &PdfTempDir, name: &str, script: &str) -> String {
        let path = temp.path(name);
        let scratch = temp.path(&format!(".{name}.{}.tmp", laravel::str::uuid()));
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&scratch).unwrap();
            file.write_all(script.as_bytes()).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o755)).unwrap();
            file.sync_all().unwrap();
        }
        std::fs::rename(&scratch, &path).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn old_poppler_without_tsv_is_explicitly_unsupported() {
        let temp = PdfTempDir::new().unwrap();
        let pdfinfo = write_executable(
            &temp,
            "pdfinfo",
            "#!/bin/sh\nif [ \"$1\" = -v ]; then echo 'pdfinfo version 24.02.0'; fi\nexit 0\n",
        );
        let pdftotext = write_executable(
            &temp,
            "pdftotext",
            "#!/bin/sh\ncase \"$1\" in\n-h) printf '  -cropbox\\n' ;;\n-v) echo 'pdftotext version 22.02.0' ;;\nesac\nexit 0\n",
        );
        let pdftoppm = write_executable(
            &temp,
            "pdftoppm",
            "#!/bin/sh\ncase \"$1\" in\n-h) printf '  -cropbox\\n  -scale-to <int>\\n' ;;\n-v) echo 'pdftoppm version 24.02.0' ;;\nesac\nexit 0\n",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let error = validate_poppler_runtime_with(&pdfinfo, &pdftotext, &pdftoppm)
                .await
                .expect_err("Poppler without -tsv must be rejected");
            assert!(error.to_string().starts_with("PDF runtime unsupported:"), "{error}");
            assert!(error.to_string().contains("-tsv"));
        });
    }

    #[test]
    fn pdftotext_subprocess_failure_is_not_silent_no_text() {
        let temp = PdfTempDir::new().unwrap();
        let pdftotext = write_executable(&temp, "pdftotext", "#!/bin/sh\necho broken >&2\nexit 3\n");
        let input = temp.path("input.pdf");
        std::fs::write(&input, b"%PDF-1.4\n").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let error = extract_text_layer_with(&input, &one_page_info(), &pdftotext)
                .await
                .expect_err("a failed pdftotext subprocess must not become empty evidence");
            assert!(error.to_string().contains("could not be extracted"), "{error}");
        });
    }

    #[test]
    fn successful_header_only_tsv_is_legitimate_no_text() {
        let temp = PdfTempDir::new().unwrap();
        let pdftotext = write_executable(
            &temp,
            "pdftotext",
            "#!/bin/sh\nfor last; do :; done\nprintf 'level\\tpage_num\\tpar_num\\tblock_num\\tline_num\\tword_num\\tleft\\ttop\\twidth\\theight\\tconf\\ttext\\n' > \"$last\"\nexit 0\n",
        );
        let input = temp.path("input.pdf");
        std::fs::write(&input, b"%PDF-1.4\n").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let text = extract_text_layer_with(&input, &one_page_info(), &pdftotext)
                .await
                .expect("a successful empty text layer is legitimate");
            assert!(!text.has_text_layer);
            assert!(text.pages[0].lines.is_empty());
        });
    }

    #[test]
    fn subprocess_environment_is_scrubbed() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let output = run_command(limited_command("/usr/bin/env"), Duration::from_secs(2), "env fixture")
                .await
                .expect("env fixture should run");
            assert!(output.status.success());
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout
                    .lines()
                    .all(|line| line.starts_with("LC_ALL=") || line.starts_with("PATH=")),
                "unexpected child environment: {stdout}"
            );
        });
    }

    #[test]
    fn subprocess_output_is_bounded() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut command = limited_command("sh");
            command
                .arg("-c")
                .arg("i=0; while [ $i -lt 1000 ]; do printf '0123456789012345678901234567890123456789012345678901234567890123456789\\n'; i=$((i + 1)); done");
            let output = run_command(command, Duration::from_secs(5), "output fixture")
                .await
                .expect("bounded output fixture should run");
            assert!(output.status.success());
            assert_eq!(output.stdout.len(), MAX_PROCESS_OUTPUT_BYTES);
            assert!(output.stdout_truncated);
        });
    }
}
