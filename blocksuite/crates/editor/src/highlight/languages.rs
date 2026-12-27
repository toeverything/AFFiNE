/// Supported language families for the pure-Rust syntax highlighter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LanguageId {
    Plain,
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    C,
    Cpp,
    Java,
    Kotlin,
    Swift,
    Shell,
    Json,
    Yaml,
    Toml,
    Sql,
    Html,
    Css,
    Markdown,
    Latex,
    Typst,
    Mermaid,
    Graphql,
    Dockerfile,
    Diff,
    Ruby,
    Php,
    CSharp,
    Lua,
    Zig,
}

/// Static lexer configuration for one language family.
#[derive(Clone, Copy, Debug)]
pub struct LanguageSpec {
    pub line_comment: Option<&'static str>,
    pub hash_comment: bool,
    pub block_comment: Option<(&'static str, &'static str)>,
    pub nested_block_comments: bool,
    pub backtick_strings: bool,
    pub triple_quotes: bool,
    pub keywords: &'static [&'static str],
    pub types: &'static [&'static str],
    pub constants: &'static [&'static str],
}

/// Resolve a language identifier or alias (case-insensitive) to a [`LanguageId`].
pub fn resolve_language(raw: &str) -> LanguageId {
    let trimmed = raw.trim();
    if trimmed.len() > 16 || !trimmed.is_ascii() {
        return LanguageId::Plain;
    }
    let mut lower = [0u8; 16];
    let len = trimmed.len();
    lower[..len].copy_from_slice(trimmed.as_bytes());
    lower[..len].make_ascii_lowercase();
    match &lower[..len] {
        b"rs" | b"rust" => LanguageId::Rust,
        b"ts" | b"typescript" | b"mts" | b"cts" => LanguageId::TypeScript,
        b"tsx" => LanguageId::Tsx,
        b"js" | b"javascript" | b"mjs" | b"cjs" | b"jsx" => LanguageId::JavaScript,
        b"py" | b"python" | b"py3" => LanguageId::Python,
        b"go" | b"golang" => LanguageId::Go,
        b"c" | b"h" => LanguageId::C,
        b"cpp" | b"c++" | b"cc" | b"cxx" | b"hpp" | b"hh" => LanguageId::Cpp,
        b"java" => LanguageId::Java,
        b"kt" | b"kts" | b"kotlin" => LanguageId::Kotlin,
        b"swift" => LanguageId::Swift,
        b"sh" | b"bash" | b"zsh" | b"shell" | b"fish" => LanguageId::Shell,
        b"json" | b"jsonc" | b"json5" => LanguageId::Json,
        b"yaml" | b"yml" => LanguageId::Yaml,
        b"toml" => LanguageId::Toml,
        b"sql" | b"postgres" | b"postgresql" | b"sqlite" | b"mysql" => LanguageId::Sql,
        b"html" | b"htm" | b"xml" | b"svg" => LanguageId::Html,
        b"css" | b"scss" | b"sass" | b"less" => LanguageId::Css,
        b"md" | b"markdown" | b"mdx" => LanguageId::Markdown,
        b"latex" | b"tex" | b"math" => LanguageId::Latex,
        b"typst" | b"typ" => LanguageId::Typst,
        b"mermaid" | b"mmd" => LanguageId::Mermaid,
        b"graphql" | b"gql" => LanguageId::Graphql,
        b"dockerfile" | b"docker" => LanguageId::Dockerfile,
        b"diff" | b"patch" => LanguageId::Diff,
        b"rb" | b"ruby" => LanguageId::Ruby,
        b"php" => LanguageId::Php,
        b"cs" | b"csharp" | b"c#" => LanguageId::CSharp,
        b"lua" => LanguageId::Lua,
        b"zig" => LanguageId::Zig,
        _ => LanguageId::Plain,
    }
}

const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "type", "unsafe", "use",
    "where", "while",
];
const RUST_TYPES: &[&str] = &[
    "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
    "i128", "isize", "f32", "f64", "String", "Vec", "Option", "Result", "Box", "Arc", "Rc",
];
const JS_KW: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "try",
    "type",
    "typeof",
    "var",
    "void",
    "while",
    "yield",
];
const JS_TYPES: &[&str] = &[
    "any", "bigint", "boolean", "never", "number", "object", "string", "symbol", "unknown", "void",
    "Array", "Map", "Set", "Promise", "Record", "Partial", "Readonly",
];
const PY_KW: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "match", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];
const PY_TYPES: &[&str] = &[
    "int", "float", "str", "bool", "list", "dict", "set", "tuple", "bytes", "object", "Any",
];
const GO_KW: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];
const GO_TYPES: &[&str] = &[
    "any", "bool", "byte", "error", "float32", "float64", "int", "int8", "int16", "int32", "int64",
    "rune", "string", "uint", "uint8", "uint16", "uint32", "uint64", "uintptr",
];
const C_KW: &[&str] = &[
    "auto",
    "break",
    "case",
    "class",
    "const",
    "constexpr",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "extern",
    "for",
    "goto",
    "if",
    "inline",
    "namespace",
    "new",
    "noexcept",
    "operator",
    "override",
    "private",
    "protected",
    "public",
    "return",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "try",
    "typedef",
    "typename",
    "union",
    "using",
    "virtual",
    "volatile",
    "while",
];
const C_TYPES: &[&str] = &[
    "void", "bool", "char", "short", "int", "long", "float", "double", "signed", "unsigned",
    "size_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "int32_t", "int64_t",
];
const JVM_KW: &[&str] = &[
    "abstract",
    "as",
    "break",
    "case",
    "catch",
    "class",
    "companion",
    "const",
    "continue",
    "data",
    "default",
    "do",
    "else",
    "enum",
    "extends",
    "final",
    "finally",
    "for",
    "fun",
    "guard",
    "if",
    "implements",
    "import",
    "in",
    "init",
    "interface",
    "internal",
    "is",
    "let",
    "new",
    "object",
    "open",
    "override",
    "package",
    "private",
    "protected",
    "protocol",
    "public",
    "return",
    "sealed",
    "self",
    "static",
    "struct",
    "super",
    "suspend",
    "switch",
    "this",
    "throw",
    "throws",
    "try",
    "val",
    "var",
    "when",
    "while",
];
const SH_KW: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in",
    "local", "return", "then", "until", "while",
];
const SQL_KW: &[&str] = &[
    "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE",
    "TABLE", "INDEX", "DROP", "ALTER", "JOIN", "LEFT", "RIGHT", "INNER", "OUTER", "ON", "GROUP",
    "BY", "ORDER", "ASC", "DESC", "LIMIT", "OFFSET", "AND", "OR", "NOT", "AS", "DISTINCT", "UNION",
    "ALL", "CASE", "WHEN", "THEN", "ELSE", "END", "PRIMARY", "KEY", "NULL", "select", "from",
    "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "join",
    "on", "group", "by", "order", "limit", "and", "or", "not", "as", "null",
];
const MERMAID_KW: &[&str] = &[
    "graph",
    "flowchart",
    "sequenceDiagram",
    "classDiagram",
    "stateDiagram",
    "erDiagram",
    "gantt",
    "pie",
    "subgraph",
    "end",
    "participant",
    "actor",
    "loop",
    "alt",
    "else",
    "opt",
    "note",
    "TD",
    "LR",
    "TB",
    "RL",
];
const GQL_KW: &[&str] = &[
    "query",
    "mutation",
    "subscription",
    "fragment",
    "on",
    "type",
    "interface",
    "union",
    "enum",
    "input",
    "scalar",
    "schema",
    "extend",
    "directive",
];
const DOCKER_KW: &[&str] = &[
    "FROM",
    "RUN",
    "CMD",
    "LABEL",
    "EXPOSE",
    "ENV",
    "ADD",
    "COPY",
    "ENTRYPOINT",
    "VOLUME",
    "USER",
    "WORKDIR",
    "ARG",
    "ONBUILD",
    "HEALTHCHECK",
    "SHELL",
    "AS",
];
const COMMON_CONSTS: &[&str] = &[
    "true",
    "false",
    "null",
    "nil",
    "None",
    "True",
    "False",
    "undefined",
    "NaN",
    "Some",
    "Ok",
    "Err",
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct WordFilter {
    len_mask: u64,
    first_lo: u64,
    first_hi: u64,
}

impl WordFilter {
    const fn from_words(words: &[&str]) -> (Self, u8) {
        let (mut len_mask, mut first_lo, mut first_hi, mut max_len, mut i) = (0, 0, 0, 0usize, 0);
        while i < words.len() {
            let bytes = words[i].as_bytes();
            if bytes.len() > max_len {
                max_len = bytes.len();
            }
            if !bytes.is_empty() && bytes.len() < 64 {
                len_mask |= 1u64 << bytes.len();
                let b = bytes[0];
                if b < 64 {
                    first_lo |= 1u64 << b;
                } else if b < 128 {
                    first_hi |= 1u64 << (b - 64);
                }
            }
            i += 1;
        }
        let filter = Self {
            len_mask,
            first_lo,
            first_hi,
        };
        (filter, if max_len > 255 { 255 } else { max_len as u8 })
    }

    #[inline]
    pub(crate) fn may_contain(&self, word: &str) -> bool {
        let bytes = word.as_bytes();
        let len = bytes.len();
        if len == 0 || len >= 64 || ((self.len_mask >> len) & 1) == 0 {
            return false;
        }
        match bytes[0] {
            b @ 0..=63 => ((self.first_lo >> b) & 1) != 0,
            b @ 64..=127 => ((self.first_hi >> (b - 64)) & 1) != 0,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LanguageLookup {
    pub(crate) spec: LanguageSpec,
    pub(crate) any_max_len: u8,
    pub(crate) keywords: WordFilter,
    pub(crate) types: WordFilter,
    pub(crate) constants: WordFilter,
}

impl LanguageLookup {
    const fn from_spec(spec: LanguageSpec) -> Self {
        let (keywords, k_max) = WordFilter::from_words(spec.keywords);
        let (types, t_max) = WordFilter::from_words(spec.types);
        let (constants, c_max) = WordFilter::from_words(spec.constants);
        let kt = if k_max > t_max { k_max } else { t_max };
        let any_max_len = if kt > c_max { kt } else { c_max };
        Self {
            spec,
            any_max_len,
            keywords,
            types,
            constants,
        }
    }
}

const EMPTY_LOOKUP: LanguageLookup =
    LanguageLookup::from_spec(build_language_spec(LanguageId::Plain));

/// Every language family that the highlighter lexes.
pub(crate) const ALL_LANGUAGES: [LanguageId; 31] = {
    use LanguageId::*;
    [
        Plain, Rust, TypeScript, Tsx, JavaScript, Python, Go, C, Cpp, Java, Kotlin, Swift, Shell,
        Json, Yaml, Toml, Sql, Html, Css, Markdown, Latex, Typst, Mermaid, Graphql, Dockerfile,
        Diff, Ruby, Php, CSharp, Lua, Zig,
    ]
};

const LANGUAGE_LOOKUPS: [LanguageLookup; 31] = {
    let all = ALL_LANGUAGES;
    let mut table = [EMPTY_LOOKUP; 31];
    let mut i = 0;
    while i < all.len() {
        let lang = all[i];
        table[lang as usize] = LanguageLookup::from_spec(build_language_spec(lang));
        i += 1;
    }
    table
};

pub(crate) fn language_lookup(lang: LanguageId) -> &'static LanguageLookup {
    &LANGUAGE_LOOKUPS[lang as usize]
}

pub fn language_spec(lang: LanguageId) -> LanguageSpec {
    language_lookup(lang).spec
}

const DEFAULT_SPEC: LanguageSpec = LanguageSpec {
    line_comment: None,
    hash_comment: false,
    block_comment: None,
    nested_block_comments: false,
    backtick_strings: false,
    triple_quotes: false,
    keywords: &[],
    types: &[],
    constants: COMMON_CONSTS,
};

const fn build_language_spec(lang: LanguageId) -> LanguageSpec {
    match lang {
        LanguageId::Rust => LanguageSpec {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            nested_block_comments: true,
            keywords: RUST_KW,
            types: RUST_TYPES,
            ..DEFAULT_SPEC
        },
        LanguageId::TypeScript | LanguageId::Tsx | LanguageId::JavaScript => LanguageSpec {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            backtick_strings: true,
            keywords: JS_KW,
            types: JS_TYPES,
            ..DEFAULT_SPEC
        },
        LanguageId::Python => LanguageSpec {
            hash_comment: true,
            triple_quotes: true,
            keywords: PY_KW,
            types: PY_TYPES,
            ..DEFAULT_SPEC
        },
        LanguageId::Go => LanguageSpec {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            backtick_strings: true,
            keywords: GO_KW,
            types: GO_TYPES,
            ..DEFAULT_SPEC
        },
        LanguageId::C | LanguageId::Cpp | LanguageId::Zig => LanguageSpec {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            keywords: C_KW,
            types: C_TYPES,
            ..DEFAULT_SPEC
        },
        LanguageId::Java
        | LanguageId::Kotlin
        | LanguageId::Swift
        | LanguageId::CSharp
        | LanguageId::Php => LanguageSpec {
            line_comment: Some("//"),
            hash_comment: matches!(lang, LanguageId::Php),
            block_comment: Some(("/*", "*/")),
            nested_block_comments: matches!(lang, LanguageId::Swift | LanguageId::Kotlin),
            triple_quotes: matches!(lang, LanguageId::Kotlin | LanguageId::Swift),
            keywords: JVM_KW,
            types: RUST_TYPES,
            ..DEFAULT_SPEC
        },
        LanguageId::Shell | LanguageId::Ruby => LanguageSpec {
            hash_comment: true,
            backtick_strings: true,
            keywords: SH_KW,
            ..DEFAULT_SPEC
        },
        LanguageId::Sql => LanguageSpec {
            line_comment: Some("--"),
            block_comment: Some(("/*", "*/")),
            keywords: SQL_KW,
            types: &["INT", "TEXT", "VARCHAR", "BOOLEAN", "TIMESTAMP", "JSONB"],
            ..DEFAULT_SPEC
        },
        LanguageId::Lua => LanguageSpec {
            line_comment: Some("--"),
            block_comment: Some(("--[[", "]]")),
            keywords: &[
                "and", "break", "do", "else", "elseif", "end", "for", "function", "if", "in",
                "local", "not", "or", "repeat", "return", "then", "until", "while",
            ],
            ..DEFAULT_SPEC
        },
        LanguageId::Mermaid => LanguageSpec {
            line_comment: Some("%%"),
            keywords: MERMAID_KW,
            constants: &[],
            ..DEFAULT_SPEC
        },
        LanguageId::Graphql => LanguageSpec {
            hash_comment: true,
            triple_quotes: true,
            keywords: GQL_KW,
            types: &["Int", "Float", "String", "Boolean", "ID"],
            ..DEFAULT_SPEC
        },
        LanguageId::Dockerfile => LanguageSpec {
            hash_comment: true,
            keywords: DOCKER_KW,
            constants: &[],
            ..DEFAULT_SPEC
        },
        LanguageId::Json | LanguageId::Yaml | LanguageId::Toml => LanguageSpec {
            hash_comment: !matches!(lang, LanguageId::Json),
            triple_quotes: matches!(lang, LanguageId::Toml),
            ..DEFAULT_SPEC
        },
        LanguageId::Css => LanguageSpec {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            keywords: &[
                "@media",
                "@import",
                "@keyframes",
                "@supports",
                "@layer",
                "!important",
            ],
            constants: &[
                "none", "auto", "inherit", "initial", "flex", "grid", "block",
            ],
            ..DEFAULT_SPEC
        },
        LanguageId::Typst => LanguageSpec {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            nested_block_comments: true,
            backtick_strings: true,
            keywords: &[
                "let", "set", "show", "import", "include", "if", "else", "for", "in", "while",
                "return", "break", "continue",
            ],
            ..DEFAULT_SPEC
        },
        LanguageId::Html
        | LanguageId::Markdown
        | LanguageId::Latex
        | LanguageId::Diff
        | LanguageId::Plain => LanguageSpec {
            constants: &[],
            ..DEFAULT_SPEC
        },
    }
}
