//! Sony URL rules, ported from `FetchPkg.Core/ManifestUrl.cs`.

use percent_encoding::percent_decode_str;
use url::Url;

fn ends_with_ci(text: &str, suffix: &str) -> bool {
    text.len() >= suffix.len()
        && text.as_bytes()[text.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

/// Returns the JSON manifest URL when it can be derived without guessing.
pub fn manifest_url(source: &Url) -> Option<Url> {
    let path = source.path();
    if ends_with_ci(path, ".json") {
        return Some(source.clone());
    }
    // PS5 `_sc.pkg` and its manifest are siblings sharing the revision and hash.
    if ends_with_ci(path, "_sc.pkg") {
        return Some(replace_tail(source, "_sc.pkg".len()));
    }
    // On the PS4 ppkgo layout the manifest is a sibling of the PKG.
    if uses_legacy_layout(source) {
        if ends_with_ci(path, "-DP.pkg") {
            return Some(replace_tail(source, "-DP.pkg".len()));
        }
        if let Some(len) = numbered_suffix_len(path) {
            return Some(replace_tail(source, len));
        }
        if ends_with_ci(path, ".pkg") {
            return Some(replace_tail(source, ".pkg".len()));
        }
    }
    None
}

/// Why a URL cannot be downloaded as a complete package, if that is the case.
pub fn rejection(source: &Url) -> Option<&'static str> {
    if !matches!(source.scheme(), "http" | "https") {
        return Some("Only HTTP and HTTPS package links are supported.");
    }
    if manifest_url(source).is_some() {
        return None;
    }
    let path = source.path();
    if !ends_with_ci(path, ".pkg") {
        return Some(
            "Unsupported URL. Use a Sony JSON manifest, a PS5 _sc.pkg link, or a direct standalone PKG.",
        );
    }
    if path.to_ascii_lowercase().contains("/app/pkg/") && !ends_with_ci(path, "-DP.pkg") {
        return Some(
            "This PS5 /app/pkg/ link is only a piece of the package. Its JSON manifest uses a different \
             /app/info/ revision and hash that cannot be derived from this URL. Use the JSON or \
             _sc.pkg link instead.",
        );
    }
    if numbered_suffix_len(path).is_some() {
        return Some("This URL is only one numbered PKG piece. Use the JSON manifest instead.");
    }
    None
}

pub fn is_sony_package(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    matches!(url.scheme(), "http" | "https")
        && (host == "playstation.net" || host.ends_with(".playstation.net"))
        && (ends_with_ci(url.path(), ".pkg") || ends_with_ci(url.path(), ".json"))
}

pub fn suggest_file_name(source: &Url) -> String {
    let url = manifest_url(source).unwrap_or_else(|| source.clone());
    let last = url.path().rsplit('/').next().unwrap_or_default();
    let mut name = percent_decode_str(last).decode_utf8_lossy().into_owned();
    if name.trim().is_empty() {
        return "package.pkg".into();
    }
    if ends_with_ci(&name, ".json") {
        name.truncate(name.len() - 5);
        name.push_str(".pkg");
    } else if !ends_with_ci(&name, ".pkg") {
        name.push_str(".pkg");
    }
    // Also replace characters that exFAT/NTFS drives reject: PKGs often go to one.
    name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect()
}

fn uses_legacy_layout(url: &Url) -> bool {
    url.host_str() == Some("gs2.ww.prod.dl.playstation.net")
        || url.path().to_ascii_lowercase().contains("/ppkgo/")
}

fn replace_tail(source: &Url, tail: usize) -> Url {
    let path = source.path();
    let mut url = source.clone();
    url.set_path(&format!("{}.json", &path[..path.len() - tail]));
    url
}

/// Length of a `_<digits>.pkg` suffix.
fn numbered_suffix_len(path: &str) -> Option<usize> {
    if !ends_with_ci(path, ".pkg") {
        return None;
    }
    let stem = &path[..path.len() - 4];
    let head = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    (head.len() < stem.len() && head.ends_with('_')).then(|| path.len() - head.len() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(url: &str) -> Option<String> {
        manifest_url(&Url::parse(url).unwrap()).map(String::from)
    }

    #[test]
    fn ps5_sc_package_maps_to_sibling_json() {
        assert_eq!(
            manifest(
                "https://sgst.prod.dl.playstation.net/sgst/prod/00/PPSA1/app/info/3/f_ab/X-V01_sc.pkg?a=1"
            )
            .unwrap(),
            "https://sgst.prod.dl.playstation.net/sgst/prod/00/PPSA1/app/info/3/f_ab/X-V01.json?a=1"
        );
    }

    #[test]
    fn ps5_pieces_are_never_guessed() {
        let url = Url::parse("https://sgst.prod.dl.playstation.net/x/app/pkg/3/f_ab/X_0.pkg").unwrap();
        assert!(manifest_url(&url).is_none());
        assert!(rejection(&url).unwrap().contains("/app/pkg/"));
    }

    #[test]
    fn ps4_layout() {
        let base = "http://gs2.ww.prod.dl.playstation.net/gs2/ppkgo/prod/C/1/f_a/f/N";
        let json = format!("{base}.json");
        for suffix in ["_0.pkg", "_12.pkg", "-DP.pkg", ".pkg", "_sc.pkg", ".json"] {
            assert_eq!(manifest(&format!("{base}{suffix}")).as_ref(), Some(&json), "{suffix}");
        }
    }

    #[test]
    fn standalone_and_invalid() {
        let check = |u: &str| rejection(&Url::parse(u).unwrap());
        assert!(check("https://a.playstation.net/x/full.pkg").is_none());
        assert!(check("https://a.playstation.net/x/part_3.pkg").is_some());
        assert!(check("ftp://a.playstation.net/x/full.pkg").is_some());
        assert!(!is_sony_package(&Url::parse("https://evilplaystation.net/a.pkg").unwrap()));
    }

    #[test]
    fn file_names_are_safe() {
        let name = |u: &str| suggest_file_name(&Url::parse(u).unwrap());
        assert_eq!(name("https://h/a/G.json"), "G.pkg");
        assert_eq!(name("https://h/a/G_sc.pkg"), "G.pkg");
        assert_eq!(name("https://h/a/..%2F..%2Fetc.pkg"), ".._.._etc.pkg");
        assert_eq!(name("https://h/"), "package.pkg");
    }
}
