//! The filter lists' popup rules ("$popup": uBlock's, EasyList's — adblock-rust leaves them out):
//! a popup a web page opens to an address they name isn't opened (web.rs: on_before_popup, and
//! a popup's page as it goes somewhere else, on_before_browse). Their kinds: "||host^" (a host
//! and those under it), a pattern ("||host/path*", "/pop.php?", "*" any, "^" a separator, "|"
//! an end), with "domain=a.com|~b.com" (opened by pages there), "third-party" or "first-party";
//! "@@" exceptions. Rules in /regex/ form are left out.

use regex::Regex;
use std::collections::HashMap;

#[derive(Default)]
pub struct Rules {
    hosts: HashMap<String, Vec<Options>>, // "||host^": by host
    patterns: Vec<(Regex, Options)>,
    exceptions: Vec<(Regex, Options)>,
}

#[derive(Default, Clone)]
struct Options {
    domains: Vec<String>,
    not_domains: Vec<String>,
    third_party: Option<bool>,
}

impl Options {
    fn parse(opts: &str) -> Option<Options> {
        let mut o = Options::default();
        let mut popup = false;
        for opt in opts.split(',') {
            let opt = opt.trim();
            match opt {
                "popup" => popup = true,
                "third-party" | "3p" => o.third_party = Some(true),
                "~third-party" | "first-party" | "1p" => o.third_party = Some(false),
                _ if opt.starts_with("domain=") || opt.starts_with("from=") => {
                    for d in opt.split_once('=').unwrap().1.split('|') {
                        match d.strip_prefix('~') {
                            Some(d) => o.not_domains.push(d.to_ascii_lowercase()),
                            None => o.domains.push(d.to_ascii_lowercase()),
                        }
                    }
                }
                _ => {}
            }
        }
        popup.then_some(o)
    }

    // For a popup opened by a page at `opener` (its host), to `host`.
    fn applies(&self, opener: &str, host: &str) -> bool {
        let under = |h: &str, d: &str| h == d || h.ends_with(&format!(".{d}")) || (d.ends_with(".*") && entity(h, &d[..d.len() - 2]));
        if !self.domains.is_empty() && !self.domains.iter().any(|d| under(opener, d)) {
            return false;
        }
        if self.not_domains.iter().any(|d| under(opener, d)) {
            return false;
        }
        match self.third_party {
            Some(third) => third != (site(opener) == site(host)),
            None => true,
        }
    }
}

// "youtube.co.uk" is under the entity "youtube" (youtube.*).
fn entity(host: &str, name: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    (0..labels.len()).any(|i| {
        let rest = labels[i..].join(".");
        rest.strip_prefix(name).is_some_and(|tail| tail.starts_with('.') && tail.len() > 1 && tail[1..].split('.').count() <= 2)
    })
}

// A host's site, roughly: its last two labels (three, where the second-last is short: co.uk).
fn site(host: &str) -> String {
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let keep = if n >= 3 && labels[n - 2].len() <= 3 && labels[n - 1].len() == 2 { 3 } else { 2 };
    labels[n.saturating_sub(keep)..].join(".")
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?.split(':').next()?;
    Some(host.to_ascii_lowercase())
}

// A pattern (adblock's: "||", "|", "*", "^") as a regex.
fn pattern(p: &str) -> Option<Regex> {
    let (mut re, mut p) = (String::from("(?i)"), p);
    if let Some(rest) = p.strip_prefix("||") {
        re.push_str(r"^[a-z][a-z0-9+.-]*://([^/?#]*\.)?");
        p = rest;
    } else if let Some(rest) = p.strip_prefix('|') {
        re.push('^');
        p = rest;
    }
    let end = p.ends_with('|') && !p.ends_with("\\|");
    let p = if end { &p[..p.len() - 1] } else { p };
    for c in p.chars() {
        match c {
            '*' => re.push_str(".*"),
            '^' => re.push_str(r"(?:[^\w.%-]|$)"),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    if end {
        re.push('$');
    }
    Regex::new(&re).ok()
}

impl Rules {
    /// The popup rules in a filter list's text.
    pub fn parse(text: &str) -> Rules {
        let mut rules = Rules::default();
        // ("badfilter": the rule it names, the same without that option, isn't one; nor is it itself.
        // They were taken as rules of their own: what a list meant to let through, refused twice.)
        let without = |line: &str| line.rsplit_once('$').map(|(pat, opts)| format!("{pat}${}", opts.split(',').map(str::trim).filter(|o| *o != "badfilter").collect::<Vec<_>>().join(",")));
        let is_bad = |line: &str| line.rsplit_once('$').is_some_and(|(_, opts)| opts.split(',').any(|o| o.trim() == "badfilter"));
        let bad: std::collections::HashSet<String> = text.lines().map(str::trim).filter(|l| l.contains("popup") && is_bad(l)).filter_map(without).collect();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('!') || line.contains("##") || line.contains("#@#") || line.contains("#?#") || !line.contains("popup") {
                continue;
            }
            if is_bad(line) || (!bad.is_empty() && without(line).is_some_and(|l| bad.contains(&l))) {
                continue;
            }
            let Some((pat, opts)) = line.rsplit_once('$') else { continue };
            let Some(options) = Options::parse(opts) else { continue };
            if let Some(pat) = pat.strip_prefix("@@") {
                if let Some(re) = (!pat.starts_with('/') || !pat.ends_with('/')).then(|| pattern(pat)).flatten() {
                    rules.exceptions.push((re, options));
                }
                continue;
            }
            if pat.len() > 1 && pat.starts_with('/') && pat.ends_with('/') {
                continue; // (a regex)
            }
            // "||host^" (or "||host"): by host.
            if let Some(host) = pat.strip_prefix("||").map(|h| h.strip_suffix('^').unwrap_or(h))
                && !host.is_empty()
                && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            {
                rules.hosts.entry(host.to_ascii_lowercase()).or_default().push(options);
                continue;
            }
            if let Some(re) = pattern(pat) {
                rules.patterns.push((re, options));
            }
        }
        rules
    }

    pub fn len(&self) -> usize {
        self.hosts.values().map(Vec::len).sum::<usize>() + self.patterns.len()
    }

    /// Why a popup to `url`, opened by a page at `opener`, isn't to be opened (a rule says so), or None.
    pub fn refuses(&self, url: &str, opener: &str) -> Option<&'static str> {
        let host = host_of(url)?;
        let from = host_of(opener).unwrap_or_default();
        if self.exceptions.iter().any(|(re, o)| re.is_match(url) && o.applies(&from, &host)) {
            return None;
        }
        // (The host, and each it's under.)
        let labels: Vec<&str> = host.split('.').collect();
        for i in 0..labels.len().saturating_sub(1) {
            if let Some(options) = self.hosts.get(&labels[i..].join("."))
                && options.iter().any(|o| o.applies(&from, &host))
            {
                return Some("filters");
            }
        }
        self.patterns.iter().any(|(re, o)| re.is_match(url) && o.applies(&from, &host)).then_some("filters")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let r = Rules::parse("||ads.example^$popup\n||track.net^$popup,third-party\n/pop.php?$popup\n||site.com^$popup,domain=a.com\n@@||ads.example/ok$popup\n||normal.com^$script");
        assert_eq!(r.refuses("https://x.ads.example/go", "https://page.com/"), Some("filters"));
        assert_eq!(r.refuses("https://ads.example/ok", "https://page.com/"), None);
        assert_eq!(r.refuses("https://track.net/a", "https://track.net/b"), None);
        assert_eq!(r.refuses("https://track.net/a", "https://other.org/"), Some("filters"));
        assert_eq!(r.refuses("https://cdn.io/pop.php?z=1", "https://p.org/"), Some("filters"));
        assert_eq!(r.refuses("https://site.com/", "https://b.com/"), None);
        assert_eq!(r.refuses("https://site.com/", "https://www.a.com/"), Some("filters"));
        assert_eq!(r.refuses("https://normal.com/", "https://p.org/"), None);
        let r = Rules::parse("||shop.example^$popup\n||shop.example^$popup,badfilter\n||ads.example^$popup");
        assert_eq!(r.refuses("https://shop.example/", "https://p.org/"), None);
        assert_eq!(r.refuses("https://ads.example/", "https://p.org/"), Some("filters"));
    }
}
