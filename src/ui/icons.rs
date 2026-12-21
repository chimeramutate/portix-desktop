//! The Flutter app's SVG icons: OS logos for profiles, and the
//! material-icon-theme file and folder icons for the Files view.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use portix_ui::gpui::{Image, ImageFormat};

// `FILE_ICONS: &[(name, svg bytes)]`, sorted by name; written by build.rs from assets/files.
include!(concat!(env!("OUT_DIR"), "/file_icons.rs"));

/// The OS logos, by the file name `osIconAsset` ends with.
const OS_ICONS: [(&str, &[u8]); 9] = [
    ("apple.svg", include_bytes!("../../assets/os/apple.svg")),
    ("arch-linux.svg", include_bytes!("../../assets/os/arch-linux.svg")),
    ("centos-linux.svg", include_bytes!("../../assets/os/centos-linux.svg")),
    ("debian-linux.svg", include_bytes!("../../assets/os/debian-linux.svg")),
    ("fedora-linux.svg", include_bytes!("../../assets/os/fedora-linux.svg")),
    ("linux.svg", include_bytes!("../../assets/os/linux.svg")),
    ("redhat-linux.svg", include_bytes!("../../assets/os/redhat-linux.svg")),
    ("ubuntu-linux.svg", include_bytes!("../../assets/os/ubuntu-linux.svg")),
    ("windows.svg", include_bytes!("../../assets/os/windows.svg")),
];

fn svg(bytes: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()))
}

/// Flutter's `osIconAssetFor`: the logo for an OS name from a system snapshot.
pub fn os_icon_asset_for(os: &str) -> &'static str {
    let os = os.to_lowercase();
    let has = |s: &str| os.contains(s);
    if has("ubuntu") {
        "assets/icons/os/ubuntu-linux.svg"
    } else if has("debian") {
        "assets/icons/os/debian-linux.svg"
    } else if has("fedora") {
        "assets/icons/os/fedora-linux.svg"
    } else if has("centos") {
        "assets/icons/os/centos-linux.svg"
    } else if has("red hat") || has("redhat") {
        "assets/icons/os/redhat-linux.svg"
    } else if has("arch") {
        "assets/icons/os/arch-linux.svg"
    } else if has("windows") {
        "assets/icons/os/windows.svg"
    } else if has("darwin") || has("mac") || has("apple") {
        "assets/icons/os/apple.svg"
    } else {
        "assets/icons/os/linux.svg"
    }
}

/// The logo for `asset`; None when it is empty or not one of Flutter's.
pub fn os_logo(asset: &str) -> Option<Arc<Image>> {
    static LOGOS: OnceLock<Vec<(&str, Arc<Image>)>> = OnceLock::new();
    let logos = LOGOS.get_or_init(|| OS_ICONS.iter().map(|(name, bytes)| (*name, svg(bytes))).collect());
    let file = asset.trim().rsplit('/').next()?;
    logos.iter().find(|(name, _)| *name == file).map(|(_, logo)| logo.clone())
}

/// Material icons (outlined set, as the Flutter app uses), drawn in a color.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Glyph {
    Add,
    More,
    Edit,
    Copy,
    Delete,
    Palette,
    Lock,
    Cable,
    Wifi,
    Check,
    Upload,
    Download,
    GridView,
    ListView,
    Extension,
    Cluster,
    Calendar,
    ArrowDropDown,
    ArrowDropUp,
    ArrowRight,
    ArrowBack,
    Terminal,
    TableChart,
    Description,
    Refresh,
    ToTop,
    ToBottom,
    FilterList,
    Search,
    Close,
    /// Two arrows passing, as Postman marks a request.
    SyncAlt,
    Cloud,
    /// A stacked server, for an SSH server.
    Dns,
    /// Simple Icons' amazons3 (CC0), for S3 storage of any provider.
    S3,
    /// Material Design Icons' folder-network (Pictogrammers Free License), for WebDAV.
    WebDav,
    Folder,
    Layers,
    PlayArrow,
    Share,
    Paste,
    Duplicate,
    MoveFolder,
    Visibility,
    VisibilityOff,
    /// A globe, for HTTP.
    Public,
    /// A hexagon around a triangle, for GraphQL.
    Graphql,
    /// A center joined to six points, for gRPC.
    Hub,
    /// Waves from a point, for server-sent events.
    RssFeed,
    Code,
    /// A floppy disk, for saving.
    Save,
    /// Three lines, to show a hidden list.
    Menu,
    /// Three lines and an arrow to the left, to hide a list.
    MenuOpen,
    DragIndicator,
    OpenInNew,
}

impl Glyph {
    /// An icon by the name an extension gives it, such as "copy" or "search".
    pub fn named(name: &str) -> Option<Glyph> {
        Some(match name {
            "add" => Glyph::Add,
            "more" => Glyph::More,
            "edit" => Glyph::Edit,
            "copy" => Glyph::Copy,
            "delete" => Glyph::Delete,
            "lock" => Glyph::Lock,
            "check" => Glyph::Check,
            "upload" => Glyph::Upload,
            "download" => Glyph::Download,
            "calendar" => Glyph::Calendar,
            "arrow_drop_down" => Glyph::ArrowDropDown,
            "arrow_drop_up" => Glyph::ArrowDropUp,
            "arrow_right" => Glyph::ArrowRight,
            "arrow_back" => Glyph::ArrowBack,
            "terminal" => Glyph::Terminal,
            "table_chart" => Glyph::TableChart,
            "description" => Glyph::Description,
            "refresh" => Glyph::Refresh,
            "to_top" => Glyph::ToTop,
            "to_bottom" => Glyph::ToBottom,
            "filter_list" => Glyph::FilterList,
            "search" => Glyph::Search,
            "close" => Glyph::Close,
            "sync_alt" => Glyph::SyncAlt,
            "cloud" => Glyph::Cloud,
            "dns" => Glyph::Dns,
            "s3" => Glyph::S3,
            "webdav" => Glyph::WebDav,
            "folder" => Glyph::Folder,
            "layers" => Glyph::Layers,
            "play_arrow" => Glyph::PlayArrow,
            "share" => Glyph::Share,
            "content_paste" => Glyph::Paste,
            "library_add" => Glyph::Duplicate,
            "drive_file_move" => Glyph::MoveFolder,
            "public" => Glyph::Public,
            "graphql" => Glyph::Graphql,
            "hub" => Glyph::Hub,
            "cable" => Glyph::Cable,
            "rss_feed" => Glyph::RssFeed,
            "code" => Glyph::Code,
            "save" => Glyph::Save,
            "menu" => Glyph::Menu,
            "menu_open" => Glyph::MenuOpen,
            "drag_indicator" => Glyph::DragIndicator,
            "open_in_new" => Glyph::OpenInNew,
            _ => return None,
        })
    }

    fn body(self) -> &'static str {
        match self {
            Glyph::Search => r#"<path d="M15.5 14h-.79l-.28-.27C15.41 12.59 16 11.11 16 9.5 16 5.91 13.09 3 9.5 3S3 5.91 3 9.5 5.91 16 9.5 16c1.61 0 3.09-.59 4.23-1.57l.27.28v.79l5 4.99L20.49 19l-4.99-5zm-6 0C7.01 14 5 11.99 5 9.5S7.01 5 9.5 5 14 7.01 14 9.5 11.99 14 9.5 14z"/>"#,
            Glyph::Close => r#"<path d="M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z"/>"#,
            Glyph::FilterList => r#"<path d="M10 18h4v-2h-4v2zM3 6v2h18V6H3zm3 7h12v-2H6v2z"/>"#,
            Glyph::Add => r#"<path d="M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z"/>"#,
            Glyph::More => r#"<path d="M6 10c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm12 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm-6 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z"/>"#,
            Glyph::Edit => r#"<path d="M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM5.92 19H5v-.92l9.06-9.06.92.92L5.92 19zM20.71 5.63l-2.34-2.34c-.2-.2-.45-.29-.71-.29s-.51.1-.7.29l-1.83 1.83 3.75 3.75 1.83-1.83c.39-.39.39-1.02 0-1.41z"/>"#,
            Glyph::Copy => r#"<path d="M16 1H4c-1.1 0-2 .9-2 2v14h2V3h12V1zm3 4H8c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h11c1.1 0 2-.9 2-2V7c0-1.1-.9-2-2-2zm0 16H8V7h11v14z"/>"#,
            Glyph::Delete => r#"<path d="M6 19c0 1.1.9 2 2 2h8c1.1 0 2-.9 2-2V7H6v12zM8 9h8v10H8V9zm7.5-5l-1-1h-5l-1 1H5v2h14V4z"/>"#,
            Glyph::Lock => r#"<path d="M18 8h-1V6c0-2.76-2.24-5-5-5S7 3.24 7 6v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2zm-6 9c-1.1 0-2-.9-2-2s.9-2 2-2 2 .9 2 2-.9 2-2 2zm3.1-9H8.9V6c0-1.71 1.39-3.1 3.1-3.1 1.71 0 3.1 1.39 3.1 3.1v2z"/>"#,
            Glyph::Cable => r#"<path d="M20 5V4c0-.55-.45-1-1-1h-2c-.55 0-1 .45-1 1v1h-1v4c0 .55.45 1 1 1h1v7c0 1.1-.9 2-2 2s-2-.9-2-2V7c0-2.21-1.79-4-4-4S5 4.79 5 7v7H4c-.55 0-1 .45-1 1v4h1v1c0 .55.45 1 1 1h2c.55 0 1-.45 1-1v-1h1v-4c0-.55-.45-1-1-1H7V7c0-1.1.9-2 2-2s2 .9 2 2v10c0 2.21 1.79 4 4 4s4-1.79 4-4v-7h1c.55 0 1-.45 1-1V5h-1z"/>"#,
            Glyph::Wifi => r#"<path d="M1 9l2 2c4.97-4.97 13.03-4.97 18 0l2-2C16.93 2.93 7.08 2.93 1 9zm8 8l3 3 3-3c-1.65-1.66-4.34-1.66-6 0zm-4-4l2 2c2.76-2.76 7.24-2.76 10 0l2-2C15.14 9.14 8.87 9.14 5 13z"/>"#,
            Glyph::Check => r#"<path d="M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm-2 15l-5-5 1.41-1.41L10 14.17l7.59-7.59L19 8l-9 9z"/>"#,
            Glyph::Upload => r#"<path d="M9 16h6v-6h4l-7-7-7 7h4zm-4 2h14v2H5z"/>"#,
            Glyph::Download => r#"<path d="M19 9h-4V3H9v6H5l7 7 7-7zM5 18v2h14v-2H5z"/>"#,
            Glyph::GridView => r#"<path d="M3 3v8h8V3H3zm6 6H5V5h4v4zm-6 4v8h8v-8H3zm6 6H5v-4h4v4zm4-16v8h8V3h-8zm6 6h-4V5h4v4zm-6 4v8h8v-8h-8zm6 6h-4v-4h4v4z"/>"#,
            Glyph::ListView => r#"<path d="M3 14h4v-4H3v4zm0 5h4v-4H3v4zM3 9h4V5H3v4zm5 5h13v-4H8v4zm0 5h13v-4H8v4zM8 5v4h13V5H8z"/>"#,
            Glyph::Extension => r#"<path d="M10.5 4.5c.28 0 .5.22.5.5v2h6v6h2c.28 0 .5.22.5.5s-.22.5-.5.5h-2v6h-2.12c-.68-1.75-2.39-3-4.38-3s-3.7 1.25-4.38 3H4v-2.12c1.75-.68 3-2.39 3-4.38 0-1.99-1.24-3.7-2.99-4.38L4 7h6V5c0-.28.22-.5.5-.5m0-2C9.12 2.5 8 3.62 8 5H4c-1.1 0-1.99.9-1.99 2v3.8h.29c1.49 0 2.7 1.21 2.7 2.7s-1.21 2.7-2.7 2.7H2V20c0 1.1.9 2 2 2h3.8v-.3c0-1.49 1.21-2.7 2.7-2.7s2.7 1.21 2.7 2.7v.3H17c1.1 0 2-.9 2-2v-4c1.38 0 2.5-1.12 2.5-2.5S20.38 11 19 11V7c0-1.1-.9-2-2-2h-4c0-1.38-1.12-2.5-2.5-2.5z"/>"#,
            Glyph::Cluster => r#"<path d="M8.4 18.2c.38.5.6 1.12.6 1.8 0 1.66-1.34 3-3 3s-3-1.34-3-3 1.34-3 3-3c.44 0 .85.09 1.23.26l1.41-1.77c-.92-1.03-1.29-2.39-1.09-3.69l-2.03-.68c-.54.83-1.46 1.38-2.52 1.38-1.66 0-3-1.34-3-3s1.34-3 3-3 3 1.34 3 3c0 .07 0 .14-.01.21l2.03.68c.64-1.21 1.82-2.09 3.22-2.32V5.91C9.96 5.57 9 4.4 9 3c0-1.66 1.34-3 3-3s3 1.34 3 3c0 1.4-.96 2.57-2.25 2.91v2.16c1.4.23 2.58 1.11 3.22 2.32l2.03-.68c-.01-.07-.01-.14-.01-.21 0-1.66 1.34-3 3-3s3 1.34 3 3-1.34 3-3 3c-1.06 0-1.98-.55-2.52-1.37l-2.03.68c.2 1.29-.16 2.65-1.09 3.69l1.41 1.77c.38-.16.79-.26 1.23-.26 1.66 0 3 1.34 3 3s-1.34 3-3 3-3-1.34-3-3c0-.68.22-1.3.6-1.8l-1.41-1.77c-1.35.75-3.01.76-4.37 0L8.4 18.2z"/>"#,
            Glyph::Calendar => r#"<path d="M20 3h-1V1h-2v2H7V1H5v2H4c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm0 18H4V10h16v11zm0-13H4V5h16v3z"/>"#,
            Glyph::ArrowDropDown => r#"<path d="M7 10l5 5 5-5z"/>"#,
            Glyph::ArrowDropUp => r#"<path d="M7 14l5-5 5 5z"/>"#,
            Glyph::ArrowRight => r#"<path d="M10 17l5-5-5-5v10z"/>"#,
            Glyph::ArrowBack => r#"<path d="M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20v-2z"/>"#,
            Glyph::Terminal => r#"<path d="M20 4H4c-1.11 0-2 .9-2 2v12c0 1.1.89 2 2 2h16c1.1 0 2-.9 2-2V6c0-1.1-.89-2-2-2zm0 14H4V8h16v10zm-2-1h-6v-2h6v2zM7.5 17l-1.41-1.41L8.67 13l-2.59-2.59L7.5 9l4 4-4 4z"/>"#,
            Glyph::TableChart => r#"<path d="M10 10.02h5V21h-5zM17 21h3c1.1 0 2-.9 2-2v-9h-5v11zm3-18H5c-1.1 0-2 .9-2 2v3h19V5c0-1.1-.9-2-2-2zM3 19c0 1.1.9 2 2 2h3V10H3v9z"/>"#,
            Glyph::Description => r#"<path d="M14 2H6c-1.1 0-1.99.9-1.99 2L4 20c0 1.1.89 2 1.99 2H18c1.1 0 2-.9 2-2V8l-6-6zm2 16H8v-2h8v2zm0-4H8v-2h8v2zm-3-5V3.5L18.5 9H13z"/>"#,
            Glyph::SyncAlt => r#"<path d="M22 8l-4-4v3H3v2h15v3l4-4zM2 16l4 4v-3h15v-2H6v-3l-4 4z"/>"#,
            Glyph::Cloud => r#"<path d="M19.35 10.04C18.67 6.59 15.64 4 12 4 9.11 4 6.6 5.64 5.35 8.04 2.34 8.36 0 10.91 0 14c0 3.31 2.69 6 6 6h13c2.76 0 5-2.24 5-5 0-2.64-2.05-4.78-4.65-4.96z"/>"#,
            Glyph::S3 => r#"<path d="M20.913 13.147l.12-.895c.947.576 1.258.922 1.354 1.071-.16.031-.562.046-1.474-.176zm-2.174 7.988a.547.547 0 0 0-.005.073c0 .084-.207.405-1.124.768a10.28 10.28 0 0 1-1.438.432c-1.405.325-3.128.504-4.853.504-4.612 0-7.412-1.184-7.412-1.704a.547.547 0 0 0-.005-.073L1.81 5.602c.135.078.28.154.432.227.042.02.086.038.128.057.134.062.272.122.417.18l.179.069c.154.058.314.114.478.168.043.013.084.029.13.043.207.065.423.127.646.187l.176.044c.175.044.353.087.534.127a23.414 23.414 0 0 0 .843.17l.121.023c.252.045.508.085.768.122.071.011.144.02.216.03.2.027.4.053.604.077l.24.027c.245.026.49.05.74.07l.081.009c.275.022.552.04.83.056l.233.012c.21.01.422.018.633.025a33.088 33.088 0 0 0 2.795-.026l.232-.011c.278-.016.555-.034.83-.056l.08-.008c.25-.02.497-.045.742-.072l.238-.026c.205-.024.408-.05.609-.077.07-.01.141-.019.211-.03.261-.037.519-.078.772-.122l.111-.02c.215-.04.427-.082.634-.125l.212-.047c.186-.041.368-.085.546-.13l.166-.042c.225-.06.444-.122.654-.189.04-.012.077-.026.115-.038a10.6 10.6 0 0 0 .493-.173c.058-.021.114-.044.17-.066.15-.06.293-.12.43-.185.038-.017.079-.034.116-.052.153-.073.3-.15.436-.228l-.976 7.245c-2.488-.78-5.805-2.292-7.311-3a1.09 1.09 0 0 0-1.088-1.085c-.6 0-1.088.489-1.088 1.088 0 .6.488 1.089 1.088 1.089.196 0 .378-.056.537-.148 1.72.812 5.144 2.367 7.715 3.15zm-7.42-20.047c5.677 0 9.676 1.759 9.75 2.736l-.014.113c-.01.033-.031.067-.048.101-.015.028-.026.057-.047.087-.024.033-.058.068-.09.102-.028.03-.051.06-.084.09-.038.035-.087.07-.133.105-.04.03-.074.06-.119.091-.053.036-.116.071-.177.107-.05.03-.095.06-.15.09-.068.036-.147.073-.222.11-.059.028-.114.057-.177.085-.084.038-.177.074-.268.111-.068.027-.13.054-.203.082-.097.036-.205.072-.31.107-.075.026-.148.053-.228.079-.111.035-.233.069-.35.103-.085.024-.165.05-.253.073-.124.034-.258.065-.389.098-.093.022-.181.046-.278.068-.139.032-.287.061-.433.091-.098.02-.191.041-.293.06-.155.03-.32.057-.482.084-.1.018-.198.036-.302.052-.166.026-.342.048-.515.072-.11.014-.213.03-.325.044-.181.023-.372.041-.56.06-.11.012-.218.025-.332.036-.188.016-.386.029-.58.043-.122.009-.24.02-.364.028-.207.012-.422.02-.635.028-.12.005-.234.012-.354.016a35.605 35.605 0 0 1-2.069 0c-.12-.004-.234-.011-.352-.016-.214-.008-.43-.016-.637-.028-.122-.008-.238-.02-.36-.027-.195-.015-.394-.028-.584-.044-.11-.01-.215-.024-.324-.035-.19-.02-.384-.038-.568-.06l-.315-.044c-.176-.024-.355-.046-.525-.073-.1-.015-.192-.033-.29-.05-.167-.028-.335-.055-.494-.086-.096-.018-.183-.038-.276-.056-.151-.032-.305-.062-.45-.095-.09-.02-.173-.043-.26-.064-.138-.034-.277-.067-.407-.102-.082-.022-.157-.046-.235-.069a11.75 11.75 0 0 1-.368-.108c-.075-.024-.141-.049-.213-.073-.11-.037-.223-.075-.325-.113-.067-.025-.125-.051-.188-.077-.096-.038-.195-.076-.282-.115-.06-.027-.11-.054-.166-.08-.08-.039-.162-.077-.233-.116-.052-.028-.094-.055-.142-.084-.063-.038-.13-.075-.185-.113-.043-.029-.075-.058-.113-.086-.048-.037-.098-.073-.139-.11-.032-.029-.054-.057-.08-.087-.033-.035-.069-.07-.093-.104-.02-.03-.031-.058-.046-.086-.018-.035-.039-.068-.049-.102l-.015-.113c.076-.977 4.074-2.736 9.748-2.736zm12.182 12.124c-.118-.628-.84-1.291-2.31-2.128l.963-7.16a.531.531 0 0 0 .005-.073C22.16 1.581 16.447 0 11.32 0 6.194 0 .482 1.581.482 3.851a.58.58 0 0 0 .005.072L2.819 21.25c.071 2.002 5.236 2.75 8.5 2.75 1.805 0 3.615-.188 5.098-.531.598-.138 1.133-.3 1.592-.48 1.18-.467 1.789-1.053 1.813-1.739l.945-7.018c.557.131 1.016.197 1.389.197.54 0 .902-.137 1.134-.413a.956.956 0 0 0 .21-.804Z"/>"#,
            Glyph::WebDav => r#"<path d="M3,15V5A2,2 0 0,1 5,3H11L13,5H19A2,2 0 0,1 21,7V15A2,2 0 0,1 19,17H13V19H14A1,1 0 0,1 15,20H22V22H15A1,1 0 0,1 14,23H10A1,1 0 0,1 9,22H2V20H9A1,1 0 0,1 10,19H11V17H5A2,2 0 0,1 3,15Z"/>"#,
            Glyph::Dns => r#"<path d="M20 13H4c-.55 0-1 .45-1 1v6c0 .55.45 1 1 1h16c.55 0 1-.45 1-1v-6c0-.55-.45-1-1-1zM7 19c-1.1 0-2-.9-2-2s.9-2 2-2 2 .9 2 2-.9 2-2 2zM20 3H4c-.55 0-1 .45-1 1v6c0 .55.45 1 1 1h16c.55 0 1-.45 1-1V4c0-.55-.45-1-1-1zM7 9c-1.1 0-2-.9-2-2s.9-2 2-2 2 .9 2 2-.9 2-2 2z"/>"#,
            Glyph::Folder => r#"<path d="M20 6h-8l-2-2H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2zm0 12H4V8h16v10z"/>"#,
            Glyph::Layers => r#"<path d="M11.99 18.54l-7.37-5.73L3 14.07l9 7 9-7-1.63-1.27-7.38 5.74zM12 16l7.36-5.73L21 9l-9-7-9 7 1.63 1.27L12 16z"/>"#,
            Glyph::PlayArrow => r#"<path d="M8 5v14l11-7z"/>"#,
            Glyph::Public => r#"<path d="M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm-1 17.93c-3.95-.49-7-3.85-7-7.93 0-.62.08-1.21.21-1.79L9 15v1c0 1.1.9 2 2 2v1.93zm6.9-2.54c-.26-.81-1-1.39-1.9-1.39h-1v-3c0-.55-.45-1-1-1H8v-2h2c.55 0 1-.45 1-1V7h2c1.1 0 2-.9 2-2v-.41c2.93 1.19 5 4.06 5 7.41 0 2.08-.8 3.97-2.1 5.39z"/>"#,
            Glyph::Graphql => r#"<path fill-rule="evenodd" d="M12 3l7.79 4.5v9L12 21l-7.79-4.5v-9zM12 4.6L5.6 8.3v7.4l6.4 3.7 6.4-3.7V8.3zM12 3l7.79 13.5H4.21zM12 5.8L6.63 15.1h10.74z"/><circle cx="12" cy="3.4" r="1.9"/><circle cx="19.5" cy="7.7" r="1.9"/><circle cx="19.5" cy="16.3" r="1.9"/><circle cx="12" cy="20.6" r="1.9"/><circle cx="4.5" cy="16.3" r="1.9"/><circle cx="4.5" cy="7.7" r="1.9"/>"#,
            Glyph::DragIndicator => r#"<path d="M11 18c0 1.1-.9 2-2 2s-2-.9-2-2 .9-2 2-2 2 .9 2 2zm-2-8c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0-6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm6 4c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm0 2c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0 6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z"/>"#,
            Glyph::Hub => r#"<path d="M8.4 18.2c.38.5.6 1.12.6 1.8 0 1.66-1.34 3-3 3s-3-1.34-3-3 1.34-3 3-3c.44 0 .85.09 1.23.26l1.41-1.77c-.92-1.03-1.29-2.39-1.09-3.69l-2.03-.68c-.54.83-1.46 1.38-2.52 1.38-1.66 0-3-1.34-3-3s1.34-3 3-3 3 1.34 3 3c0 .07 0 .14-.01.21l2.03.68c.64-1.21 1.82-2.09 3.22-2.32V5.91C9.96 5.57 9 4.4 9 3c0-1.66 1.34-3 3-3s3 1.34 3 3c0 1.4-.96 2.57-2.25 2.91v2.16c1.4.23 2.58 1.11 3.22 2.32l2.03-.68c-.01-.07-.01-.14-.01-.21 0-1.66 1.34-3 3-3s3 1.34 3 3-1.34 3-3 3c-1.06 0-1.98-.55-2.52-1.37l-2.03.68c.2 1.29-.16 2.65-1.09 3.69l1.41 1.77c.38-.17.79-.26 1.23-.26 1.66 0 3 1.34 3 3s-1.34 3-3 3-3-1.34-3-3c0-.68.22-1.3.6-1.8l-1.41-1.77c-1.35.75-3.01.76-4.37 0L8.4 18.2z"/>"#,
            Glyph::Code => r#"<path d="M9.4 16.6L4.8 12l4.6-4.6L8 6l-6 6 6 6 1.4-1.4zm5.2 0l4.6-4.6-4.6-4.6L16 6l6 6-6 6-1.4-1.4z"/>"#,
            Glyph::Save => r#"<path d="M17 3H5c-1.11 0-2 .9-2 2v14c0 1.1.89 2 2 2h14c1.1 0 2-.9 2-2V7l-4-4zm2 16H5V5h11.17L19 7.83V19zm-7-7c-1.66 0-3 1.34-3 3s1.34 3 3 3 3-1.34 3-3-1.34-3-3-3zM6 6h9v4H6z"/>"#,
            Glyph::Menu => r#"<path d="M3 18h18v-2H3v2zm0-5h18v-2H3v2zm0-7v2h18V6H3z"/>"#,
            Glyph::OpenInNew => r#"<path d="M19 19H5V5h7V3H5c-1.11 0-2 .9-2 2v14c0 1.1.89 2 2 2h14c1.1 0 2-.9 2-2v-7h-2v7zM14 3v2h3.59l-9.83 9.83 1.41 1.41L19 6.41V10h2V3h-7z"/>"#,
            Glyph::MenuOpen => r#"<path d="M3 18h13v-2H3v2zm0-5h10v-2H3v2zm0-7v2h13V6H3zm18 9.59L17.42 12 21 8.41 19.59 7l-5 5 5 5L21 15.59z"/>"#,
            Glyph::RssFeed => r#"<circle cx="6.18" cy="17.82" r="2.18"/><path d="M4 4.44v2.83c7.03 0 12.73 5.7 12.73 12.73h2.83c0-8.59-6.97-15.56-15.56-15.56zm0 5.66v2.83c3.9 0 7.07 3.17 7.07 7.07h2.83c0-5.47-4.43-9.9-9.9-9.9z"/>"#,
            Glyph::Share => r#"<path d="M18 16.08c-.76 0-1.44.3-1.96.77L8.91 12.7c.05-.23.09-.46.09-.7s-.04-.47-.09-.7l7.05-4.11c.54.5 1.25.81 2.04.81 1.66 0 3-1.34 3-3s-1.34-3-3-3-3 1.34-3 3c0 .24.04.47.09.7L8.04 9.81C7.5 9.31 6.79 9 6 9c-1.66 0-3 1.34-3 3s1.34 3 3 3c.79 0 1.5-.31 2.04-.81l7.12 4.16c-.05.21-.08.43-.08.65 0 1.61 1.31 2.92 2.92 2.92s2.92-1.31 2.92-2.92-1.31-2.92-2.92-2.92z"/>"#,
            Glyph::Paste => r#"<path d="M19 2h-4.18C14.4.84 13.3 0 12 0S9.6.84 9.18 2H5c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2V4c0-1.1-.9-2-2-2zm-7 0c.55 0 1 .45 1 1s-.45 1-1 1-1-.45-1-1 .45-1 1-1zm7 18H5V4h2v3h10V4h2v16z"/>"#,
            Glyph::Duplicate => r#"<path d="M4 6H2v14c0 1.1.9 2 2 2h14v-2H4V6zm16-4H8c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V4c0-1.1-.9-2-2-2zm0 14H8V4h12v12zm-7-2h2v-3h3V9h-3V6h-2v3h-3v2h3z"/>"#,
            Glyph::MoveFolder => r#"<path d="M20 6h-8l-2-2H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2zm0 12H4V8h16v10zm-7.84-2L16 12.17 12.16 8.33v2.67H8v2.33h4.16V16z"/>"#,
            Glyph::Visibility => r#"<path d="M12 6c3.79 0 7.17 2.13 8.82 5.5C19.17 14.87 15.79 17 12 17s-7.17-2.13-8.82-5.5C4.83 8.13 8.21 6 12 6m0-2C7 4 2.73 7.11 1 11.5 2.73 15.89 7 19 12 19s9.27-3.11 11-7.5C21.27 7.11 17 4 12 4zm0 5c1.38 0 2.5 1.12 2.5 2.5S13.38 14 12 14s-2.5-1.12-2.5-2.5S10.62 9 12 9m0-2c-2.48 0-4.5 2.02-4.5 4.5S9.52 16 12 16s4.5-2.02 4.5-4.5S14.48 7 12 7z"/>"#,
            Glyph::VisibilityOff => r#"<path d="M12 6c3.79 0 7.17 2.13 8.82 5.5-.59 1.22-1.42 2.27-2.41 3.12l1.41 1.41c1.39-1.23 2.49-2.77 3.18-4.53C21.27 7.11 17 4 12 4c-1.27 0-2.49.2-3.64.57l1.65 1.65C10.66 6.09 11.32 6 12 6zm-1.07 1.14L13 9.21c.57.25 1.03.71 1.28 1.28l2.07 2.07c.08-.34.14-.7.14-1.07C16.5 9.01 14.48 7 12 7c-.37 0-.72.05-1.07.14zM2.01 3.87l2.68 2.68C3.06 7.83 1.77 9.53 1 11.5 2.73 15.89 7 19 12 19c1.52 0 2.98-.29 4.32-.82l3.42 3.42 1.41-1.41L3.42 2.45 2.01 3.87zm7.5 7.5l2.61 2.61c-.04.01-.08.02-.12.02-1.38 0-2.5-1.12-2.5-2.5 0-.05.01-.08.01-.13zm-3.4-3.4l1.75 1.75c-.23.55-.36 1.15-.36 1.78 0 2.48 2.02 4.5 4.5 4.5.63 0 1.23-.13 1.77-.36l.98.98c-.88.24-1.8.38-2.75.38-3.79 0-7.17-2.13-8.82-5.5.7-1.43 1.72-2.61 2.93-3.53z"/>"#,
            Glyph::Refresh => r#"<path d="M17.65 6.35C16.2 4.9 14.21 4 12 4c-4.42 0-7.99 3.58-7.99 8s3.57 8 7.99 8c3.73 0 6.84-2.55 7.73-6h-2.08c-.82 2.33-3.04 4-5.65 4-3.31 0-6-2.69-6-6s2.69-6 6-6c1.66 0 3.14.69 4.22 1.78L13 11h7V4l-2.35 2.35z"/>"#,
            Glyph::ToTop => r#"<path d="M8 11h3v10h2V11h3l-4-4-4 4zM4 3v2h16V3H4z"/>"#,
            Glyph::ToBottom => r#"<path d="M16 13h-3V3h-2v10H8l4 4 4-4zM4 19v2h16v-2H4z"/>"#,
            Glyph::Palette => r#"<path d="M12 22C6.49 22 2 17.51 2 12S6.49 2 12 2s10 4.04 10 9c0 3.31-2.69 6-6 6h-1.77c-.28 0-.5.22-.5.5 0 .12.05.23.13.33.41.47.64 1.06.64 1.67 0 1.38-1.12 2.5-2.5 2.5zm0-18c-4.41 0-8 3.59-8 8s3.59 8 8 8c.28 0 .5-.22.5-.5 0-.16-.08-.28-.14-.35-.41-.46-.63-1.05-.63-1.65 0-1.38 1.12-2.5 2.5-2.5H16c2.21 0 4-1.79 4-4 0-3.86-3.59-7-8-7z"/><circle cx="6.5" cy="11.5" r="1.5"/><circle cx="9.5" cy="7.5" r="1.5"/><circle cx="14.5" cy="7.5" r="1.5"/><circle cx="17.5" cy="11.5" r="1.5"/>"#,
        }
    }
}

/// `glyph` in `color`; one image per pair, kept for the app's life.
pub fn glyph(glyph: Glyph, color: u32) -> Arc<Image> {
    static CACHE: OnceLock<Mutex<HashMap<(Glyph, u32), Arc<Image>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry((glyph, color))
        .or_insert_with(|| {
            svg(format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#{color:06x}">{}</svg>"##, glyph.body()).as_bytes())
        })
        .clone()
}

/// A dropdown's arrow, up while it is open. A glyph, not "▾", which Linux fonts lack.
pub fn caret(open: bool, color: u32) -> portix_ui::gpui::Img {
    use portix_ui::gpui::Styled;
    portix_ui::gpui::img(glyph(if open { Glyph::ArrowDropUp } else { Glyph::ArrowDropDown }, color)).size(portix_ui::gpui::px(16.)).flex_none()
}

/// An SVG an extension brought, drawn in `color` where it says
/// `currentColor`, else in its own colors. One image per (file, color).
pub fn svg_tinted(bytes: &[u8], color: u32) -> Arc<Image> {
    use std::hash::{Hash, Hasher};
    static CACHE: OnceLock<Mutex<HashMap<(u64, u32), Arc<Image>>>> = OnceLock::new();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry((h.finish(), color))
        .or_insert_with(|| svg(String::from_utf8_lossy(bytes).replace("currentColor", &format!("#{color:06x}")).as_bytes()))
        .clone()
}

#[derive(Default)]
struct Maps {
    name: HashMap<&'static str, &'static str>,
    ext: HashMap<&'static str, &'static str>,
    lang: HashMap<&'static str, &'static str>,
    folder: HashMap<&'static str, &'static str>,
}

fn maps() -> &'static Maps {
    static MAPS: OnceLock<Maps> = OnceLock::new();
    MAPS.get_or_init(|| {
        let mut m = Maps::default();
        for line in include_str!("../../assets/files/icons.tsv").lines().filter(|l| !l.starts_with('#')) {
            let mut cols = line.split('\t');
            let (Some(kind), Some(key), Some(icon)) = (cols.next(), cols.next(), cols.next()) else { continue };
            let map = match kind {
                "name" => &mut m.name,
                "ext" => &mut m.ext,
                "lang" => &mut m.lang,
                _ => &mut m.folder,
            };
            map.insert(key, icon);
        }
        m
    })
}

/// Flutter's `iconAssetFor`: an exact name first, then the longest extension
/// (`d.ts` before `ts`), then a language id, then the default icon.
fn icon_name(name: &str, folder: bool) -> &'static str {
    let m = maps();
    let lower = name.to_lowercase();
    if folder {
        return m.folder.get(lower.as_str()).copied().unwrap_or("folder");
    }
    if let Some(icon) = m.name.get(lower.as_str()) {
        return icon;
    }
    // From the first dot, so `.env` matches the `env` extension as in VS Code.
    for (dot, _) in lower.match_indices('.') {
        let ext = &lower[dot + 1..];
        if let Some(icon) = m.ext.get(ext).or_else(|| m.lang.get(ext)) {
            return icon;
        }
    }
    "file"
}

/// The icon for a file or folder row, built once per icon.
pub fn file_icon(name: &str, folder: bool) -> Arc<Image> {
    bundled(icon_name(name, folder)).unwrap_or_else(|| bundled("file").expect("file.svg is bundled"))
}

/// A bundled file icon by its own name, such as "python"; built once.
pub fn bundled(icon: &str) -> Option<Arc<Image>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Arc<Image>>>> = OnceLock::new();
    let (name, bytes) = FILE_ICONS[FILE_ICONS.binary_search_by_key(&icon, |(n, _)| n).ok()?];
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    Some(cache.entry(name).or_insert_with(|| svg(bytes)).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_logo_matches_flutter_asset_paths() {
        assert!(os_logo("assets/icons/os/ubuntu-linux.svg").is_some());
        assert!(os_logo("assets/icons/os/windows.svg").is_some());
        assert!(os_logo("").is_none());
        assert!(os_logo("assets/icons/os/plan9.svg").is_none());
    }

    #[test]
    fn os_names_map_like_flutter() {
        assert_eq!(os_icon_asset_for("Ubuntu 24.04 LTS"), "assets/icons/os/ubuntu-linux.svg");
        assert_eq!(os_icon_asset_for("Red Hat Enterprise Linux 9"), "assets/icons/os/redhat-linux.svg");
        assert_eq!(os_icon_asset_for("Darwin 25.5"), "assets/icons/os/apple.svg");
        assert_eq!(os_icon_asset_for("Alpine Linux"), "assets/icons/os/linux.svg");
        assert!(os_logo(os_icon_asset_for("Arch Linux")).is_some());
    }

    #[test]
    fn icon_lookup_follows_flutter() {
        assert_eq!(icon_name("Logs", true), "folder-log");
        assert_eq!(icon_name("src", true), "folder-src");
        assert_eq!(icon_name("whatever", true), "folder");
        assert_eq!(icon_name("Cargo.toml", false), icon_name("cargo.toml", false));
        assert_eq!(icon_name("main.rs", false), "rust");
        assert_eq!(icon_name("index.d.ts", false), "typescript-def");
        assert_eq!(icon_name("app.ts", false), "typescript");
        assert_eq!(icon_name("db.sql.gz", false), "zip");
        assert_eq!(icon_name("README", false), "readme");
        assert_eq!(icon_name("zz-unknown", false), "file");
    }

    /// Every icon the maps name is bundled, so no row falls back by accident.
    #[test]
    fn every_mapped_icon_is_bundled() {
        let m = maps();
        assert!(m.folder.len() > 4000 && m.ext.len() > 1000);
        for icon in [&m.name, &m.ext, &m.lang, &m.folder].into_iter().flat_map(|map| map.values()).chain(&["file", "folder"]) {
            assert!(FILE_ICONS.binary_search_by_key(icon, |(n, _)| n).is_ok(), "{icon}");
        }
    }
}
