use std::path::Path;

use crate::Severity;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Language {
    Go,
    JavaScript,
    Python,
    Rust,
    Shell,
}

impl Language {
    pub(super) fn for_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "go" => Some(Self::Go),
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "rs" => Some(Self::Rust),
            "sh" => Some(Self::Shell),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Rule {
    FixedPort,
    FixedTmpPath,
    SharedDbName,
    GlobalEnvMutation,
    GlobalChdir,
    SleepSync,
}

impl Rule {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::FixedPort => "fixed-port",
            Self::FixedTmpPath => "fixed-tmp-path",
            Self::SharedDbName => "shared-db-name",
            Self::GlobalEnvMutation => "global-env-mutation",
            Self::GlobalChdir => "global-chdir",
            Self::SleepSync => "sleep-sync",
        }
    }

    pub(super) fn severity(self) -> Severity {
        match self {
            Self::FixedPort | Self::FixedTmpPath => Severity::Error,
            _ => Severity::Warning,
        }
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::FixedPort => "fixed TCP port can collide with another shard",
            Self::FixedTmpPath => "fixed temporary path can collide with another shard",
            Self::SharedDbName => "literal database name can be shared by parallel shards",
            Self::GlobalEnvMutation => "test changes the process environment",
            Self::GlobalChdir => "test changes the process working directory",
            Self::SleepSync => "fixed sleep of at least one second can make tests timing-dependent",
        }
    }
}

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    offset: usize,
    quoted: bool,
}

impl Token<'_> {
    fn is(self, text: &str) -> bool {
        !self.quoted && self.text == text
    }
}

fn starts_with(tokens: &[Token<'_>], prefix: &[&str]) -> bool {
    tokens.len() >= prefix.len()
        && tokens
            .iter()
            .zip(prefix)
            .all(|(token, text)| token.is(text))
}

type Matches = Vec<(usize, Rule)>;

pub(super) struct Scanner {
    language: Language,
    block_depth: usize,
}

impl Scanner {
    pub(super) fn new(language: Language) -> Self {
        Self {
            language,
            block_depth: 0,
        }
    }

    pub(super) fn scan<'a>(&mut self, line: &'a str) -> (Matches, Vec<&'a str>) {
        let (tokens, allowed) = self.lex(line);
        let mut found = Vec::new();
        for (index, &token) in tokens.iter().enumerate() {
            if token.quoted {
                scan_string(token, &mut found);
                if token.text == "port"
                    && tokens.get(index + 1).is_some_and(|next| next.is(":"))
                    && let Some(port) = assigned_port(&tokens[index + 2..])
                {
                    found.push((port, Rule::FixedPort));
                }
                continue;
            }
            let tail = &tokens[index..];
            let previous = index.checked_sub(1).map(|i| tokens[i]);
            let command = self.language == Language::Shell && shell_command(previous);
            if let Some(port) = port_value(tail, command) {
                found.push((port, Rule::FixedPort));
            }

            if !previous.is_some_and(|item| item.is(".")) {
                scan_globals(self.language, tail, &mut found);
                let rust_qualifier = self.language == Language::Rust
                    && token.is("thread")
                    && previous.is_some_and(|item| item.is(":"));
                if !rust_qualifier
                    && sleep_seconds(self.language, tail, command)
                        .is_some_and(|seconds| seconds >= 1.0)
                {
                    found.push((token.offset, Rule::SleepSync));
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        (found, allowed)
    }

    fn lex<'a>(&mut self, mut rest: &'a str) -> (Vec<Token<'a>>, Vec<&'a str>) {
        let line_len = rest.len();
        let mut tokens = Vec::new();
        let mut allowed = Vec::new();
        while !rest.is_empty() {
            if self.block_depth != 0 {
                rest = self.block_comment(rest, &mut allowed);
                continue;
            }
            let trimmed = rest.trim_start();
            let after_space = rest.len() != trimmed.len();
            rest = trimmed;
            let Some(first) = rest.chars().next() else {
                break;
            };
            let offset = line_len - rest.len();
            if let Some(comment) = self.line_comment(rest, after_space, tokens.last().copied()) {
                allowed.extend(directive(comment));
                break;
            }
            if matches!(
                self.language,
                Language::Go | Language::JavaScript | Language::Rust
            ) && let Some(comment) = rest.strip_prefix("/*")
            {
                self.block_depth = 1;
                rest = self.block_comment(comment, &mut allowed);
                continue;
            }
            if let Some(quote) = quote(self.language, rest) {
                let body = &rest[quote.opening..];
                let Some(end) = quote.end(body) else { break };
                tokens.push(Token {
                    text: &body[..end],
                    offset: offset + quote.opening,
                    quoted: true,
                });
                rest = &body[end + quote.marker.len() + quote.hashes..];
                continue;
            }
            if self.language == Language::Shell
                && (after_space
                    || shell_command(tokens.last().copied())
                    || tokens.last().is_some_and(|token| token.is("=")))
                && let Some(word) = shell_literal(rest)
            {
                tokens.push(Token {
                    text: word,
                    offset,
                    quoted: true,
                });
                rest = &rest[word.len()..];
                continue;
            }
            let len = atom_len(rest, first);
            tokens.push(Token {
                text: &rest[..len],
                offset,
                quoted: false,
            });
            rest = &rest[len..];
        }
        (tokens, allowed)
    }

    fn line_comment<'a>(
        &self,
        rest: &'a str,
        after_space: bool,
        previous: Option<Token<'_>>,
    ) -> Option<&'a str> {
        match self.language {
            Language::Go | Language::JavaScript | Language::Rust => rest.strip_prefix("//"),
            Language::Python => rest.strip_prefix('#'),
            Language::Shell if after_space || shell_command(previous) => rest.strip_prefix('#'),
            Language::Shell => None,
        }
    }

    fn block_comment<'a>(&mut self, mut text: &'a str, allowed: &mut Vec<&'a str>) -> &'a str {
        let end = text.find("*/");
        allowed.extend(directive(
            end.map_or(text, |end| &text[..end])
                .trim_start_matches([' ', '\t', '*']),
        ));
        while let Some(index) = text.find(['/', '*']) {
            text = &text[index..];
            if let Some(tail) = text.strip_prefix("*/") {
                self.block_depth -= 1;
                if self.block_depth == 0 {
                    return tail;
                }
                text = tail;
            } else if self.language == Language::Rust
                && let Some(tail) = text.strip_prefix("/*")
            {
                self.block_depth += 1;
                text = tail;
            } else {
                text = &text[1..];
            }
        }
        ""
    }
}

fn directive(comment: &str) -> Option<&str> {
    let mut words = comment.split_whitespace();
    if words.next()? != "airspace-lint:" || words.next()? != "allow" {
        return None;
    }
    let rule = words.next()?;
    words.next()?;
    Some(rule)
}

#[derive(Clone, Copy)]
struct Quote {
    opening: usize,
    marker: &'static str,
    hashes: usize,
    escaped: bool,
}

impl Quote {
    fn end(self, text: &str) -> Option<usize> {
        let mut escape = false;
        for (index, ch) in text.char_indices() {
            if escape {
                escape = false;
            } else if self.escaped && ch == '\\' {
                escape = true;
            } else if let Some(after) = text[index..].strip_prefix(self.marker)
                && after
                    .as_bytes()
                    .get(..self.hashes)
                    .is_some_and(|suffix| suffix.iter().all(|&b| b == b'#'))
            {
                return Some(index);
            }
        }
        None
    }
}

fn quote(language: Language, text: &str) -> Option<Quote> {
    if language == Language::Rust
        && let Some(raw) = text.strip_prefix('r')
    {
        let hashes = raw.bytes().take_while(|&byte| byte == b'#').count();
        if raw.as_bytes().get(hashes) == Some(&b'"') {
            return Some(Quote {
                opening: hashes + 2,
                marker: "\"",
                hashes,
                escaped: false,
            });
        }
    }
    let (marker, escaped) = match text.as_bytes()[0] {
        b'"' if language == Language::Python && text.starts_with("\"\"\"") => ("\"\"\"", true),
        b'\'' if language == Language::Python && text.starts_with("'''") => ("'''", true),
        b'"' => ("\"", true),
        b'\'' if language != Language::Rust => ("'", language != Language::Shell),
        b'\'' if rust_character(&text[1..]) => ("'", true),
        b'`' if matches!(language, Language::Go | Language::JavaScript) => {
            ("`", language == Language::JavaScript)
        }
        _ => return None,
    };
    Some(Quote {
        opening: marker.len(),
        marker,
        hashes: 0,
        escaped,
    })
}

fn rust_character(text: &str) -> bool {
    let quote = Quote {
        opening: 1,
        marker: "'",
        hashes: 0,
        escaped: true,
    };
    quote.end(text).is_some_and(|end| {
        let body = &text[..end];
        body.chars().count() == 1 || body.starts_with('\\')
    })
}

fn atom_len(text: &str, first: char) -> usize {
    let number = first.is_ascii_digit()
        || first == '.' && text.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
    if !number && !first.is_alphanumeric() && first != '_' && first != '$' {
        return first.len_utf8();
    }
    let mut len = first.len_utf8();
    for ch in text[len..].chars() {
        if !(ch.is_alphanumeric()
            || matches!(ch, '_' | '$')
            || number && ch == '.' && text.as_bytes().get(len + 1).is_some_and(u8::is_ascii_digit)
            || number && matches!(ch, '+' | '-') && text[..len].ends_with(['e', 'E']))
        {
            break;
        }
        len += ch.len_utf8();
    }
    len
}

fn shell_command(previous: Option<Token<'_>>) -> bool {
    previous.is_none_or(|token| {
        !token.quoted && matches!(token.text, ";" | "&" | "|" | "(" | "then" | "do" | "else")
    })
}

fn shell_literal(text: &str) -> Option<&str> {
    let end = text
        .find(|ch: char| ch.is_whitespace() || "\"'`;|&()<>".contains(ch))
        .unwrap_or(text.len());
    let word = &text[..end];
    (word.starts_with("/tmp/")
        || word.starts_with("/var/tmp/")
        || url_parts(word).is_some()
        || endpoint_port(word).is_some())
    .then_some(word)
}

fn scan_string(token: Token<'_>, found: &mut Matches) {
    let text = token.text;
    if text.starts_with("/tmp/") || text.starts_with("/var/tmp/") {
        found.push((token.offset, Rule::FixedTmpPath));
    }
    if let Some((scheme, authority, path)) = url_parts(text) {
        let hosts = authority
            .rsplit_once('@')
            .map_or(authority, |(_, hosts)| hosts);
        let mut offset = text.len() - path.len() - hosts.len();
        for host in hosts.split(',') {
            if let Some(port) = endpoint_port(host) {
                found.push((token.offset + offset + port, Rule::FixedPort));
            }
            offset += host.len() + 1;
        }
        if database_scheme(scheme)
            && let Some(name) = path
                .strip_prefix('/')
                .map(|path| path.split(['/', '?', '#']).next().unwrap_or_default())
            && literal_db_name(name)
        {
            found.push((
                token.offset + text.len() - path.len() + 1,
                Rule::SharedDbName,
            ));
        }
    } else {
        if let Some(port) = endpoint_port(text) {
            found.push((token.offset + port, Rule::FixedPort));
        }
        scan_dsn(token, found);
    }
    let mut offset = token.offset;
    for statement in text.split(';') {
        if let Some(name) = sql_db_name(statement) {
            found.push((offset + name, Rule::SharedDbName));
        }
        offset += statement.len() + 1;
    }
}

fn url_parts(text: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = text.split_once("://")?;
    if !scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
    {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some((scheme, &rest[..end], &rest[end..]))
}

fn endpoint_port(address: &str) -> Option<usize> {
    let (host, port) = address.rsplit_once(':')?;
    let host_ok = if let Some(ip) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        ip.split_once('%')
            .map_or(ip, |(ip, _)| ip)
            .parse::<std::net::Ipv6Addr>()
            .is_ok()
    } else {
        host == "*"
            || host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
    };
    (host_ok && decimal_port(port)).then_some(host.len() + 1)
}

fn decimal_port(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit())
        && text.parse::<u16>().is_ok_and(|port| port >= 1024)
}

fn fixed_port(tokens: &[Token<'_>]) -> Option<usize> {
    let [token] = tokens else { return None };
    let fixed = if token.quoted {
        decimal_port(token.text)
    } else {
        let text = token.text.replace('_', "");
        let (base, digits) = [
            ("0x", 16),
            ("0X", 16),
            ("0o", 8),
            ("0O", 8),
            ("0b", 2),
            ("0B", 2),
        ]
        .into_iter()
        .find_map(|(prefix, base)| text.strip_prefix(prefix).map(|digits| (base, digits)))
        .unwrap_or((10, &text));
        u16::from_str_radix(digits, base).is_ok_and(|port| port >= 1024)
    };
    fixed.then_some(token.offset)
}

fn assigned_port(tokens: &[Token<'_>]) -> Option<usize> {
    let (value, rest) = tokens.split_first()?;
    if rest.first().is_none_or(|token| {
        !token.quoted && matches!(token.text, "," | ")" | "]" | "}" | ";" | "&" | "|")
    }) {
        fixed_port(std::slice::from_ref(value))
    } else {
        None
    }
}

fn port_value(tokens: &[Token<'_>], shell: bool) -> Option<usize> {
    let [name, next, tail @ ..] = tokens else {
        return None;
    };
    if name.is("port") && (next.is("=") || next.is(":")) {
        if shell
            && let [value, after, ..] = tail
            && value.offset + value.text.len() + usize::from(value.quoted) < after.offset
        {
            return fixed_port(std::slice::from_ref(value));
        }
        return assigned_port(tail);
    }
    if !matches!(
        name.text,
        "listen" | "bind" | "connect" | "createServer" | "ListenAndServe"
    ) {
        return None;
    }
    if shell && !next.is("(") {
        return fixed_port(std::slice::from_ref(next));
    }
    let args = call_args(&tokens[1..])?;
    let first = args.first()?;
    if let Some(port) = fixed_port(first) {
        return Some(port);
    }
    if matches!(name.text, "bind" | "connect") {
        if let Some(tuple) = call_args(first) {
            return fixed_port(tuple.get(1)?);
        }
        if name.is("connect") && matches!(first, [host] if host.quoted) {
            return fixed_port(args.get(1)?);
        }
    }
    None
}

fn call_args<'a, 't>(tokens: &'t [Token<'a>]) -> Option<Vec<&'t [Token<'a>]>> {
    if !starts_with(tokens, &["("]) {
        return None;
    }
    let mut args = Vec::new();
    let mut start = 1;
    let mut closing = vec![")"];
    for (index, token) in tokens.iter().enumerate().skip(1) {
        if token.quoted {
            continue;
        }
        match token.text {
            "(" => closing.push(")"),
            "[" => closing.push("]"),
            "{" => closing.push("}"),
            ")" | "]" | "}" => {
                if closing.pop() != Some(token.text) {
                    return None;
                }
                if closing.is_empty() {
                    if index != start {
                        args.push(&tokens[start..index]);
                    }
                    return Some(args);
                }
            }
            "," if closing.len() == 1 => {
                args.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    None
}

fn database_scheme(scheme: &str) -> bool {
    [
        "postgres",
        "postgresql",
        "mysql",
        "mariadb",
        "mongodb",
        "mongodb+srv",
        "redis",
        "rediss",
        "sqlserver",
        "mssql",
        "cockroachdb",
    ]
    .iter()
    .any(|name| scheme.eq_ignore_ascii_case(name))
}

fn literal_db_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        && name.chars().any(char::is_alphanumeric)
}

fn scan_dsn(token: Token<'_>, found: &mut Matches) {
    let text = token.text;
    if let Some((_, network)) = text.split_once("@tcp(")
        && let Some((address, path)) = network.split_once(")/")
    {
        if let Some(port) = endpoint_port(address) {
            found.push((
                token.offset + text.len() - network.len() + port,
                Rule::FixedPort,
            ));
        }
        let name = path.split('?').next().unwrap_or_default();
        if literal_db_name(name) {
            found.push((token.offset + text.len() - path.len(), Rule::SharedDbName));
        }
    }
    for (offset, _) in text.match_indices("dbname=") {
        if offset > 0 && !text[..offset].ends_with(char::is_whitespace) {
            continue;
        }
        let value = text[offset + "dbname=".len()..].trim_start();
        if let Some((opening, _)) = database_identifier(value) {
            found.push((
                token.offset + text.len() - value.len() + opening,
                Rule::SharedDbName,
            ));
        }
    }
}

fn sql_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let (word, rest) = text.split_at_checked(keyword.len())?;
    (word.eq_ignore_ascii_case(keyword) && rest.starts_with(char::is_whitespace))
        .then(|| rest.trim_start())
}

fn sql_db_name(statement: &str) -> Option<usize> {
    let text = statement.trim_start();
    let (value, is_use) = if let Some(value) = sql_keyword(text, "USE") {
        (value, true)
    } else {
        let value = sql_keyword(sql_keyword(text, "CREATE")?, "DATABASE")?;
        let value = sql_keyword(value, "IF")
            .and_then(|rest| sql_keyword(rest, "NOT"))
            .and_then(|rest| sql_keyword(rest, "EXISTS"))
            .unwrap_or(value);
        (value, false)
    };
    let (opening, rest) = database_identifier(value)?;
    if is_use && !rest.trim().is_empty() {
        return None;
    }
    Some(statement.len() - value.len() + opening)
}

fn database_identifier(value: &str) -> Option<(usize, &str)> {
    for marker in ["\\\"", "\\'", "\"", "'", "`", "["] {
        if let Some(body) = value.strip_prefix(marker) {
            let closing = if marker == "[" { "]" } else { marker };
            let (name, rest) = body.split_once(closing)?;
            return literal_db_name(name).then_some((marker.len(), rest));
        }
    }
    let end = value.find(char::is_whitespace).unwrap_or(value.len());
    literal_db_name(&value[..end]).then_some((0, &value[end..]))
}

fn scan_globals(language: Language, tokens: &[Token<'_>], found: &mut Matches) {
    let rule = match language {
        Language::Go if starts_with(tokens, &["os", ".", "Setenv", "("]) => Rule::GlobalEnvMutation,
        Language::Go if starts_with(tokens, &["os", ".", "Chdir", "("]) => Rule::GlobalChdir,
        Language::JavaScript if starts_with(tokens, &["process", ".", "chdir", "("]) => {
            Rule::GlobalChdir
        }
        Language::JavaScript if javascript_env_assignment(tokens) => Rule::GlobalEnvMutation,
        _ => return,
    };
    found.push((tokens[0].offset, rule));
}

fn javascript_env_assignment(tokens: &[Token<'_>]) -> bool {
    if !starts_with(tokens, &["process", ".", "env"]) {
        return false;
    }
    let rest = match &tokens[3..] {
        [dot, key, rest @ ..]
            if dot.is(".")
                && !key.quoted
                && key
                    .text
                    .starts_with(|ch: char| ch.is_alphabetic() || matches!(ch, '_' | '$')) =>
        {
            rest
        }
        [open, _, close, rest @ ..] if open.is("[") && close.is("]") => rest,
        _ => return false,
    };
    let mut operator = String::new();
    let mut offset = rest.first().map_or(0, |token| token.offset);
    for token in rest {
        if token.quoted
            || token.offset != offset
            || !token
                .text
                .bytes()
                .all(|byte| b"=+-*/%&|^<>?".contains(&byte))
        {
            break;
        }
        operator.push_str(token.text);
        offset += token.text.len();
    }
    let Some(equals) = operator.find('=') else {
        return false;
    };
    if equals == 0 && operator[1..].starts_with(['=', '>']) {
        return false;
    }
    matches!(
        &operator[..=equals],
        "=" | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "**="
            | "<<="
            | ">>="
            | ">>>="
            | "&="
            | "^="
            | "|="
            | "&&="
            | "||="
            | "??="
    )
}

fn sleep_seconds(language: Language, tokens: &[Token<'_>], shell: bool) -> Option<f64> {
    match language {
        Language::Go if starts_with(tokens, &["time", ".", "Sleep"]) => {
            go_duration(call_args(&tokens[3..])?.first()?)
        }
        Language::JavaScript if starts_with(tokens, &["Bun", ".", "sleep"]) => {
            Some(number(call_args(&tokens[3..])?.first()?)? / 1000.0)
        }
        Language::JavaScript if starts_with(tokens, &["setTimeout"]) => {
            javascript_timeout(&tokens[1..])
        }
        Language::JavaScript
            if matches!(tokens[0].text, "window" | "globalThis")
                && starts_with(&tokens[1..], &[".", "setTimeout"]) =>
        {
            javascript_timeout(&tokens[3..])
        }
        Language::Python if starts_with(tokens, &["time", ".", "sleep"]) => {
            number(call_args(&tokens[3..])?.first()?)
        }
        Language::Rust if starts_with(tokens, &["std", ":", ":", "thread", ":", ":", "sleep"]) => {
            rust_duration(call_args(&tokens[7..])?.first()?)
        }
        Language::Rust if starts_with(tokens, &["thread", ":", ":", "sleep"]) => {
            rust_duration(call_args(&tokens[4..])?.first()?)
        }
        Language::Shell if shell && starts_with(tokens, &["sleep"]) => {
            shell_duration(*tokens.get(1)?)
        }
        _ => None,
    }
}

fn number(tokens: &[Token<'_>]) -> Option<f64> {
    let [token] = tokens else { return None };
    if token.quoted
        || !token
            .text
            .starts_with(|ch: char| ch.is_ascii_digit() || ch == '.')
    {
        return None;
    }
    token.text.replace('_', "").parse().ok()
}

fn javascript_timeout(tokens: &[Token<'_>]) -> Option<f64> {
    let args = call_args(tokens)?;
    let millis = number(args.first()?).or_else(|| number(args.get(1)?))?;
    Some(millis / 1000.0)
}

fn go_duration(tokens: &[Token<'_>]) -> Option<f64> {
    if let Some(ns) = number(tokens) {
        return Some(ns / 1e9);
    }
    if let Some(index) = tokens.iter().position(|token| token.is("*")) {
        let (left, right) = (&tokens[..index], &tokens[index + 1..]);
        return number(left)
            .zip(go_unit(right))
            .or_else(|| go_unit(left).zip(number(right)))
            .map(|(a, b)| a * b);
    }
    go_unit(tokens)
}

fn go_unit(tokens: &[Token<'_>]) -> Option<f64> {
    let [time, dot, unit] = tokens else {
        return None;
    };
    if !time.is("time") || !dot.is(".") || unit.quoted {
        return None;
    }
    match unit.text {
        "Hour" => Some(3600.0),
        "Minute" => Some(60.0),
        "Second" => Some(1.0),
        "Millisecond" => Some(1e-3),
        "Microsecond" => Some(1e-6),
        "Nanosecond" => Some(1e-9),
        _ => None,
    }
}

fn rust_duration(tokens: &[Token<'_>]) -> Option<f64> {
    let tokens = if starts_with(tokens, &["std", ":", ":", "time", ":", ":"]) {
        &tokens[6..]
    } else {
        tokens
    };
    let [duration, colon, other_colon, constructor, args @ ..] = tokens else {
        return None;
    };
    if !duration.is("Duration") || !colon.is(":") || !other_colon.is(":") || constructor.quoted {
        return None;
    }
    let scale = match constructor.text {
        "from_secs" | "from_secs_f32" | "from_secs_f64" => 1.0,
        "from_millis" => 1e-3,
        "from_micros" => 1e-6,
        "from_nanos" => 1e-9,
        _ => return None,
    };
    Some(number(call_args(args)?.first()?)? * scale)
}

fn shell_duration(token: Token<'_>) -> Option<f64> {
    let text = token.text;
    for (unit, scale) in [('s', 1.0), ('m', 60.0), ('h', 3600.0), ('d', 86400.0)] {
        if let Some(value) = text.strip_suffix(unit) {
            return Some(value.parse::<f64>().ok()? * scale);
        }
    }
    text.parse().ok()
}
