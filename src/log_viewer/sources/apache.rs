//! Static Apache configuration traversal, bounded and without executing httpd.
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};

const DEPTH: usize = 4;

struct Block {
    name: String,
    active: Option<bool>,
    host: usize,
}

struct Config<'a> {
    roots: &'a Roots,
    budget: &'a mut ConfigBudget,
    sources: [Source; 2],
    server_root: Option<PathBuf>,
    defines: HashMap<String, String>,
    command_defines: HashSet<String>,
    modules: HashSet<String>,
    stack: Vec<Block>,
    chain: Vec<super::super::files::FileIdentity>,
    errors: BTreeMap<usize, PathBuf>,
    access: Vec<PathBuf>,
    next_host: usize,
    include_expansions: usize,
    directory_entries: usize,
}

pub(super) fn discover(roots: &Roots, budget: &mut ConfigBudget) -> [Source; 2] {
    discover_at(
        roots,
        budget,
        &roots.install().join("apache/conf/httpd.conf"),
        None,
        &[],
    )
}

pub(super) fn discover_at(
    roots: &Roots,
    budget: &mut ConfigBudget,
    path: &Path,
    server_root: Option<PathBuf>,
    defines: &[String],
) -> [Source; 2] {
    let mut config = Config {
        roots,
        budget,
        sources: [
            Source::new(SourceId::ApacheError),
            Source::new(SourceId::ApacheAccess),
        ],
        server_root,
        defines: HashMap::new(),
        command_defines: defines.iter().cloned().collect(),
        modules: HashSet::new(),
        stack: Vec::new(),
        chain: Vec::new(),
        errors: BTreeMap::new(),
        access: Vec::new(),
        next_host: 0,
        include_expansions: 0,
        directory_entries: 0,
    };
    config.read(path, 0, false);
    if !config.stack.is_empty() {
        config.uncertain("Apache configuration has unclosed sections");
    }
    for path in config.errors.values() {
        config.sources[0].add(roots, path);
    }
    for path in &config.access {
        config.sources[1].add(roots, path);
    }
    for source in &mut config.sources {
        if source.files.is_empty() && !source.partial && source.notes.is_empty() {
            source.note(
                Status::Unresolved,
                "No explicit file destination was found in Apache configuration",
            );
        }
        source.notes.push("Configured Apache destinations; running-process arguments and configuration loaded before edits remain unverified".into());
    }
    config.sources
}

impl Config<'_> {
    fn uncertain(&mut self, message: &str) {
        for source in &mut self.sources {
            source.uncertain(message);
        }
    }

    fn read(&mut self, path: &Path, depth: usize, optional: bool) {
        if self.budget.files >= CONFIG_FILES {
            self.uncertain("Configuration discovery limit reached");
            return;
        }
        if depth > DEPTH {
            self.uncertain("Apache include depth limit reached");
            return;
        }
        let candidate = match Candidate::inspect(path) {
            Ok(candidate) => candidate,
            Err(FileError::Missing) if optional => {
                self.budget.files += 1;
                return;
            }
            Err(error) => {
                self.budget.files += 1;
                if depth == 0 {
                    for source in &mut self.sources {
                        source.note(error.into(), &error.to_string());
                    }
                } else {
                    self.uncertain("An Apache include is missing, unreadable or unsafe");
                }
                return;
            }
        };
        if self.chain.contains(&candidate.identity()) {
            self.budget.files += 1;
            self.uncertain("Apache include cycle detected");
            return;
        }
        let text = match self.budget.read(self.roots, candidate.path()) {
            Ok(text) => text,
            Err(error) => {
                self.uncertain(&error.to_string());
                return;
            }
        };
        self.chain.push(candidate.identity());
        let mut continued = false;
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let was_continued = continued;
            continued = line.ends_with('\\');
            if continued || was_continued {
                self.uncertain("Apache continued directives are not resolved");
                continue;
            }
            self.line(line, depth);
        }
        self.chain.pop();
    }

    fn line(&mut self, line: &str, depth: usize) {
        if let Some(end) = line.strip_prefix("</").and_then(|s| s.strip_suffix('>')) {
            if self
                .stack
                .last()
                .is_some_and(|block| block.name.eq_ignore_ascii_case(end.trim()))
            {
                self.stack.pop();
            } else {
                self.uncertain("Apache section nesting cannot be resolved");
            }
            return;
        }
        let active = self.stack.iter().all(|block| block.active == Some(true));
        if let Some(section) = line.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            if self.stack.len() >= 64 {
                self.uncertain("Apache section nesting limit reached");
                return;
            }
            let Some(words) = words(section) else {
                self.uncertain("An Apache section cannot be parsed");
                return;
            };
            let Some(name) = words.first() else {
                return;
            };
            let mut host = self.stack.last().map_or(0, |block| block.host);
            let condition = match name.to_ascii_lowercase().as_str() {
                "ifmodule" | "ifdefine" => words.get(1).and_then(|value| {
                    let (negated, value) = value
                        .strip_prefix('!')
                        .map_or((false, value.as_str()), |v| (true, v));
                    let yes = if name.eq_ignore_ascii_case("ifmodule") {
                        self.modules.contains(value)
                    } else {
                        self.defines.contains_key(value) || self.command_defines.contains(value)
                    };
                    // Missing names may come from runtime -D/LoadModule overrides.
                    yes.then_some(!negated)
                }),
                "if" | "elseif" | "else" | "ifversion" => None,
                "virtualhost" => {
                    self.next_host += 1;
                    host = self.next_host;
                    Some(true)
                }
                _ => Some(true),
            };
            if active && condition.is_none() {
                self.uncertain("An Apache conditional branch requires runtime resolution");
            }
            self.stack.push(Block {
                name: name.to_owned(),
                active: condition,
                host,
            });
            return;
        }
        if !active {
            return;
        }
        let Some(words) = words(line) else {
            self.uncertain("An Apache directive cannot be parsed");
            return;
        };
        let Some(key) = words.first().map(|key| key.to_ascii_lowercase()) else {
            return;
        };
        let relevant = matches!(
            key.as_str(),
            "define"
                | "undefine"
                | "loadmodule"
                | "serverroot"
                | "include"
                | "includeoptional"
                | "errorlog"
                | "customlog"
                | "transferlog"
        );
        if !relevant {
            return;
        }
        if key == "errorlog" {
            self.errors
                .remove(&self.stack.last().map_or(0, |block| block.host));
        }
        let Some(value) = words.get(1) else {
            self.uncertain("An Apache logging or include directive has no value");
            return;
        };
        match key.as_str() {
            "define" => {
                let literal = words.get(2).map_or("", String::as_str);
                if !literal.contains(['$', '%']) {
                    if self.defines.len() < 256 {
                        self.defines.insert(value.clone(), literal.to_owned());
                    } else {
                        self.uncertain("Apache definition limit reached");
                    }
                } else {
                    self.uncertain("An Apache definition is dynamic or has no literal value");
                }
            }
            "undefine" => {
                self.defines.remove(value);
                self.command_defines.remove(value);
            }
            "loadmodule" => {
                self.modules.insert(value.clone());
                if let Some(path) = words
                    .get(2)
                    .and_then(|p| Path::new(p).file_name())
                    .and_then(|p| p.to_str())
                {
                    self.modules.insert(path.replace(".so", ".c"));
                }
            }
            _ => {
                if key == "serverroot" {
                    self.server_root = None;
                }
                let Some(value) = self.expand(value) else {
                    self.uncertain(
                        "An Apache path contains an unresolved definition or environment value",
                    );
                    return;
                };
                if value.starts_with('|')
                    || value.to_ascii_lowercase().starts_with("syslog")
                    || (value.contains(':') && !Path::new(&value).is_absolute())
                {
                    let index = usize::from(key != "errorlog");
                    self.sources[index]
                        .uncertain("A piped or provider Apache log destination is unsupported");
                    self.sources[index].status = Status::Unsupported;
                    return;
                }
                let path = match literal_path(&value, self.server_root.as_deref()) {
                    Ok(path) => path,
                    Err(message) => {
                        self.uncertain(message);
                        return;
                    }
                };
                match key.as_str() {
                    "serverroot" => {
                        self.server_root = Some(path);
                    }
                    "include" | "includeoptional" => {
                        self.include(&path, depth, key == "includeoptional")
                    }
                    "errorlog" => {
                        if self.errors.len() < DIRECTORY_ENTRIES {
                            self.errors
                                .insert(self.stack.last().map_or(0, |block| block.host), path);
                        } else {
                            self.uncertain("Apache destination limit reached");
                        }
                    }
                    _ => {
                        if self.access.len() < DIRECTORY_ENTRIES {
                            self.access.push(path);
                        } else {
                            self.uncertain("Apache destination limit reached");
                        }
                    }
                }
            }
        }
    }

    fn expand(&self, value: &str) -> Option<String> {
        let mut value = value.to_owned();
        for _ in 0..16 {
            let Some(start) = value.find("${") else {
                return (!value.contains(['$', '%'])).then_some(value);
            };
            let end = value[start + 2..].find('}')? + start + 2;
            let replacement = self.defines.get(&value[start + 2..end])?;
            if value.len() + replacement.len() > 32768 {
                return None;
            }
            value.replace_range(start..=end, replacement);
        }
        None
    }

    fn include(&mut self, path: &Path, depth: usize, optional: bool) {
        if self.include_expansions >= CONFIG_FILES || self.budget.files >= CONFIG_FILES {
            self.uncertain("Apache include expansion limit reached");
            return;
        }
        self.include_expansions += 1;
        if !path.starts_with(self.roots.install()) {
            self.uncertain("External Apache configuration includes are not read");
            return;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            self.uncertain("An Apache include path is unsupported");
            return;
        };
        if name.contains(['*', '?', '[']) {
            let Some(parent) = path
                .parent()
                .filter(|parent| !parent.to_string_lossy().contains(['*', '?', '[']))
            else {
                self.uncertain("Apache wildcard directories are not resolved");
                return;
            };
            // Support the stock *.conf family without an unbounded glob walk.
            let Some((prefix, suffix)) = name
                .split_once('*')
                .filter(|(a, b)| !a.contains(['?', '[']) && !b.contains(['*', '?', '[']))
            else {
                self.uncertain("This Apache include wildcard is unsupported");
                return;
            };
            if self.directory_entries >= DIRECTORY_ENTRIES {
                self.uncertain("Apache include directory scan limit reached");
                return;
            }
            let (entries, capped) = match files::directory_entries(
                parent,
                DIRECTORY_ENTRIES - self.directory_entries,
            ) {
                Ok(entries) => entries,
                Err(FileError::Missing) if optional => return,
                Err(_) => {
                    self.uncertain("An Apache wildcard include directory is unavailable");
                    return;
                }
            };
            self.directory_entries += entries.len();
            if capped {
                self.uncertain("Apache include directory scan limit reached");
            }
            let mut matches: Vec<_> = entries
                .into_iter()
                .filter(|path| {
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(prefix) && n.ends_with(suffix))
                })
                .collect();
            matches.sort();
            if matches.is_empty() && !optional {
                self.uncertain("A required Apache include wildcard has no matches");
            }
            for path in matches.into_iter().take(CONFIG_FILES + 1) {
                self.read(&path, depth + 1, false);
            }
        } else {
            self.read(path, depth + 1, optional);
        }
    }
}

fn words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for ch in line.chars() {
        if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if quote.is_none() && ch.is_whitespace() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(ch);
        }
    }
    if quote.is_some() {
        return None;
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}
