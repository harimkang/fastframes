//! Command-line definition.

use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(
    name = "fastframes",
    version,
    about = "Check, inspect and render declarative scene documents without a browser",
    propagate_version = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Validate a document, lay out its text and run the design lint
    Check(CheckArgs),
    /// Render one frame to a PNG
    Frame(FrameArgs),
    /// Render a contact sheet of frames to a PNG
    Sheet(SheetArgs),
    /// Measure text with a document's fonts
    Measure(MeasureArgs),
    /// Describe a document: timing, nodes, fonts, media and features
    Inspect(InspectArgs),
    /// Apply edit commands to a document
    Edit(EditArgs),
    /// Print a JSON Schema
    Schema(SchemaArgs),
    /// Print a SHA-256 of each rendered frame
    Hash(HashArgs),
    /// Render a document to an MP4 file (H.264, with AAC audio when there is sound)
    Render(RenderArgs),
    /// Write a document that plays an HTML composition (a HyperFrames project)
    ImportHtml(ImportHtmlArgs),
    /// Install or locate the browser html layers are drawn with
    Browser(BrowserArgs),
}

impl Command {
    /// Whether the command was asked for JSON output.
    pub fn json(&self) -> bool {
        match self {
            Command::Check(a) => a.json,
            Command::Frame(a) => a.json,
            Command::Sheet(a) => a.json,
            Command::Measure(a) => a.json,
            Command::Inspect(a) => a.json,
            Command::Edit(a) => a.json,
            Command::Schema(a) => a.json,
            Command::Hash(a) => a.json,
            Command::Render(a) => a.json,
            Command::ImportHtml(a) => a.json,
            Command::Browser(a) => match &a.action {
                BrowserAction::Install(a) => a.json,
                BrowserAction::Path(a) => a.json,
            },
        }
    }
}

/// Values bound into the document, merged over a job file's own.
#[derive(Args, Debug, Clone)]
pub struct BindArgs {
    /// JSON object file of input values, merged key by key over the job's
    #[arg(long, value_name = "FILE")]
    pub inputs: Option<PathBuf>,
    /// JSON array file of overrides ({"id", "set"}), appended to the job's
    #[arg(long, value_name = "FILE")]
    pub overrides: Option<PathBuf>,
    /// JSON object file of tokens, merged key by key over the job's
    #[arg(long, value_name = "FILE")]
    pub tokens: Option<PathBuf>,
}

/// How `html` layers are rendered.
#[derive(Args, Debug, Clone, Default)]
pub struct HtmlArgs {
    /// The Chrome, Chromium or chrome-headless-shell to render html layers
    /// with (default: FASTFRAMES_CHROME, then the usual install locations)
    #[arg(long, value_name = "FILE")]
    pub chrome_path: Option<PathBuf>,
    /// Let html layers load from the network
    #[arg(long)]
    pub allow_network: bool,
    /// Answer requests for URL with the local FILE (repeatable)
    #[arg(long, value_name = "URL=FILE")]
    pub map_url: Vec<String>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SafeZoneArg {
    Shorts,
    Reels,
    Tiktok,
}

#[derive(Args, Debug)]
pub struct CheckArgs {
    /// A `.ff.json` document or a `.job.json` job
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// Also check text against a platform's interface margins (9:16 only)
    #[arg(long, value_enum, value_name = "PLATFORM")]
    pub safe_zone: Option<SafeZoneArg>,
    /// Apply the fixes diagnostics offer, write the document and check again
    #[arg(long)]
    pub fix: bool,
    #[command(flatten)]
    pub html: HtmlArgs,
    /// Do not open html layers in Chrome (they are listed as skipped)
    #[arg(long)]
    pub skip_html: bool,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct FrameArgs {
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// Scene time in seconds (the frame shown at that time)
    #[arg(
        long,
        conflicts_with = "frame",
        required_unless_present = "frame",
        allow_negative_numbers = true
    )]
    pub at: Option<f64>,
    /// Frame index
    #[arg(long)]
    pub frame: Option<u64>,
    /// Output PNG
    #[arg(short, long, value_name = "FILE")]
    pub output: PathBuf,
    /// Capture html layers without the html frame cache
    #[arg(long)]
    pub no_cache: bool,
    /// Chrome tabs for html layers, 1 to 16 (default 1)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=16))]
    pub html_pages: Option<u32>,
    /// Chrome processes the tabs are split over, 1 to 4 (default 1): helps
    /// when frames are large images (full-frame video, photos), costs about
    /// 1 GB each
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=4))]
    pub html_browsers: Option<u32>,
    #[command(flatten)]
    pub html: HtmlArgs,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct SheetArgs {
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// Output PNG
    #[arg(short, long, value_name = "FILE")]
    pub output: PathBuf,
    /// Number of cells when times are chosen automatically
    #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u32).range(1..=1000))]
    pub count: u32,
    /// Comma-separated times in seconds, instead of the automatic ones
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "T1,T2,...",
        allow_negative_numbers = true
    )]
    pub at: Option<Vec<f64>>,
    /// Cells per row
    #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u32).range(1..=64))]
    pub columns: u32,
    /// Capture html layers without the html frame cache
    #[arg(long)]
    pub no_cache: bool,
    /// Chrome tabs for html layers, 1 to 16 (default 1)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=16))]
    pub html_pages: Option<u32>,
    /// Chrome processes the tabs are split over, 1 to 4 (default 1): helps
    /// when frames are large images (full-frame video, photos), costs about
    /// 1 GB each
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=4))]
    pub html_browsers: Option<u32>,
    #[command(flatten)]
    pub html: HtmlArgs,
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum BreakArg {
    Word,
    Char,
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("target").required(true).args(["node", "text"])))]
pub struct MeasureArgs {
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// Measure the text of this node
    #[arg(long, value_name = "ID")]
    pub node: Option<String>,
    /// Measure this text
    #[arg(long, requires_all = ["font", "size"])]
    pub text: Option<String>,
    /// Font name declared in the document
    #[arg(long)]
    pub font: Option<String>,
    /// Font size in pixels
    #[arg(long)]
    pub size: Option<f32>,
    /// Wrap width in pixels (no wrapping when absent)
    #[arg(long)]
    pub width: Option<f32>,
    /// Where lines may break
    #[arg(long = "break", value_enum, value_name = "MODE")]
    pub break_mode: Option<BreakArg>,
    /// Line height as a multiple of the size
    #[arg(long, default_value_t = 1.2)]
    pub line_height: f32,
    /// Extra space after each character, in pixels
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    pub letter_spacing: f32,
    /// Keep characters as separate glyphs, like `ligatures: false` (--text only)
    #[arg(long, requires = "text")]
    pub no_ligatures: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct InspectArgs {
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// Add the boxes of the nodes visible at `--at`
    #[arg(long)]
    pub layout: bool,
    /// Scene time in seconds for `--layout` (default 0)
    #[arg(long, requires = "layout", allow_negative_numbers = true)]
    pub at: Option<f64>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("commands").required(true).args(["cmd", "cmds"])))]
pub struct EditArgs {
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// One edit command (or an array of them) as JSON
    #[arg(long, value_name = "JSON")]
    pub cmd: Option<String>,
    /// A file holding an edit command or an array of them
    #[arg(long, value_name = "FILE")]
    pub cmds: Option<PathBuf>,
    /// Report what would change without writing the file
    #[arg(long)]
    pub plan: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum SchemaArg {
    #[default]
    Document,
    Component,
    Job,
    Edit,
}

#[derive(Args, Debug)]
pub struct SchemaArgs {
    /// Which schema to print. Document and component schemas describe files
    /// as written: bindings are allowed anywhere and a node with a `style`
    /// needs only `type` and `id`; `check` validates the bound document.
    #[arg(value_enum, default_value_t = SchemaArg::Document)]
    pub kind: SchemaArg,
    /// Wrap the schema as {"ok": true, "kind", "schema"}
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct HashArgs {
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// Half-open frame range `a..b` (either end may be omitted); default all
    #[arg(long, value_name = "A..B")]
    pub frames: Option<String>,
    /// Render without the frame cache (and the html frame cache)
    #[arg(long)]
    pub no_cache: bool,
    /// Frames rendered in parallel (default 1); the hashes do not depend on it
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1024))]
    pub workers: Option<u32>,
    /// Chrome tabs for html layers, 1 to 16 (default: workers, at most 4)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=16))]
    pub html_pages: Option<u32>,
    /// Chrome processes the tabs are split over, 1 to 4 (default 1): helps
    /// when frames are large images (full-frame video, photos), costs about
    /// 1 GB each
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=4))]
    pub html_browsers: Option<u32>,
    #[command(flatten)]
    pub html: HtmlArgs,
    #[arg(long)]
    pub json: bool,
}

/// The x264 presets, fastest first.
pub const PRESETS: [&str; 10] = [
    "ultrafast",
    "superfast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
    "placebo",
];

#[derive(Args, Debug)]
pub struct RenderArgs {
    /// A `.ff.json` document or a `.job.json` job
    pub doc: PathBuf,
    #[command(flatten)]
    pub bind: BindArgs,
    /// Output file (MP4)
    #[arg(short, long, value_name = "FILE")]
    pub output: PathBuf,
    /// Frames rendered in parallel (default: half the CPUs, 1 to 8)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1024))]
    pub workers: Option<u32>,
    /// Render only the half-open frame range `a..b` (either end may be omitted)
    #[arg(long, value_name = "A..B")]
    pub range: Option<String>,
    /// x264 constant rate factor: 0 is lossless, 51 the smallest file
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u8).range(0..=51))]
    pub crf: u8,
    /// x264 preset: slower presets give smaller files at the same quality
    #[arg(long, default_value = "fast", value_parser = PRESETS)]
    pub preset: String,
    /// Render without the frame cache (and the html frame cache)
    #[arg(long)]
    pub no_cache: bool,
    /// Chrome tabs for html layers, 1 to 16 (default: two per worker, at most 8)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=16))]
    pub html_pages: Option<u32>,
    /// Chrome processes the tabs are split over, 1 to 4 (default 1): helps
    /// when frames are large images (full-frame video, photos), costs about
    /// 1 GB each
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=4))]
    pub html_browsers: Option<u32>,
    #[command(flatten)]
    pub html: HtmlArgs,
    /// Also write the summary and timing statistics to this JSON file
    #[arg(long, value_name = "FILE")]
    pub stats_json: Option<PathBuf>,
    /// The ffmpeg program to use instead of the one on PATH
    #[arg(long, value_name = "PATH")]
    pub ffmpeg_path: Option<PathBuf>,
    /// The ffprobe program to use instead of the one on PATH
    #[arg(long, value_name = "PATH")]
    pub ffprobe_path: Option<PathBuf>,
    /// Replace the output file if it exists (only once the render succeeded)
    #[arg(long)]
    pub force: bool,
    /// Print one JSON summary instead of text, and no progress
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct ImportHtmlArgs {
    /// The composition: a directory with an `index.html`, or an HTML file
    pub path: PathBuf,
    /// The document to write (default: `composition.ff.json` next to the
    /// HTML); it must be in the composition's directory or above it
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
    /// Frames per second of the document
    #[arg(long, default_value_t = 30.0)]
    pub fps: f64,
    /// Length in seconds, when the root has no `data-duration` (or to
    /// override it)
    #[arg(long, value_name = "SECONDS")]
    pub duration: Option<f64>,
    /// Replace the output file if it exists
    #[arg(long)]
    pub force: bool,
    /// Do not open the page in Chrome when checking the result
    #[arg(long)]
    pub skip_html: bool,
    #[command(flatten)]
    pub html: HtmlArgs,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct BrowserArgs {
    #[command(subcommand)]
    pub action: BrowserAction,
}

#[derive(Subcommand, Debug)]
pub enum BrowserAction {
    /// Download chrome-headless-shell (Chrome for Testing) into
    /// ~/.cache/fastframes, where the rendering commands find it
    Install(BrowserInstallArgs),
    /// Print the browser html layers would be drawn with
    Path(BrowserPathArgs),
}

#[derive(Args, Debug)]
pub struct BrowserInstallArgs {
    /// The Chrome version to install, such as 140.0.7339.82 (default: the
    /// current Stable version)
    #[arg(long, value_name = "VERSION")]
    pub browser_version: Option<String>,
    /// Install from this already downloaded chrome-headless-shell zip
    /// instead of downloading; needs --browser-version
    #[arg(long, value_name = "FILE")]
    pub archive: Option<PathBuf>,
    /// Install again when this version is already there
    #[arg(long)]
    pub force: bool,
    /// Print the result as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct BrowserPathArgs {
    /// Check this Chrome, Chromium or chrome-headless-shell instead of
    /// searching
    #[arg(long, value_name = "FILE")]
    pub chrome_path: Option<PathBuf>,
    /// Print the result as JSON
    #[arg(long)]
    pub json: bool,
}
