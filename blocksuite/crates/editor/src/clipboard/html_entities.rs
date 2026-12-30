//! WHATWG HTML character references: the named references that end with `;`, the
//! legacy names that also match without it, and the numeric reference replacements.
//! https://html.spec.whatwg.org/multipage/named-characters.html
//!
//! `ENTITIES` is one string of `\0<name>;<value>` records sorted by name bytes.
//! A lookup bisects the string by byte position and steps back to the record start,
//! so the table needs no separate index.

use std::borrow::Cow;

const MAX_NAME_LEN: usize = 31;

/// Decode HTML character references in text.
pub fn decode_html_entities(input: &str) -> Cow<'_, str> {
    decode_references(input, false)
}

/// Decode HTML character references in an attribute value.
pub fn decode_html_entities_attr(input: &str) -> Cow<'_, str> {
    decode_references(input, true)
}

fn decode_references(input: &str, in_attribute: bool) -> Cow<'_, str> {
    let mut output = None;
    let mut copied = 0;
    for (amp, _) in input.match_indices('&') {
        let text = &input[amp + 1..];
        let mut numeric = [0; 4];
        let reference: Option<(usize, Cow<'_, str>)> = if let Some(digits) = text.strip_prefix('#')
        {
            numeric_reference(digits)
                .map(|(len, value)| (len + 1, Cow::Borrowed(&*value.encode_utf8(&mut numeric))))
        } else {
            named_reference(text, in_attribute)
        };
        if let Some((len, value)) = reference {
            let out = output.get_or_insert_with(|| String::with_capacity(input.len()));
            out.push_str(&input[copied..amp]);
            out.push_str(&value);
            copied = amp + 1 + len;
        }
    }
    match output {
        Some(mut out) => {
            out.push_str(&input[copied..]);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(input),
    }
}

fn named_reference(text: &str, in_attribute: bool) -> Option<(usize, Cow<'static, str>)> {
    let name = text
        .bytes()
        .take(MAX_NAME_LEN + 1)
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    if name > 0
        && name <= MAX_NAME_LEN
        && text.as_bytes().get(name) == Some(&b';')
        && let Some(value) = decode_named(&text[..name])
    {
        return Some((name + 1, value));
    }
    let (len, value) = decode_legacy_prefix(text)?;
    if in_attribute
        && text
            .as_bytes()
            .get(len)
            .is_some_and(|&byte| byte == b'=' || byte.is_ascii_alphanumeric())
    {
        return None;
    }
    Some((len, Cow::Borrowed(value)))
}

fn numeric_reference(text: &str) -> Option<(usize, char)> {
    let (radix, digits) = match text.strip_prefix(['x', 'X']) {
        Some(digits) => (16, digits),
        None => (10, text),
    };
    let significant = digits.trim_start_matches('0');
    let mut len = digits.len() - significant.len();
    let mut code = 0;
    for byte in significant.bytes() {
        let Some(digit) = char::from(byte).to_digit(radix) else {
            break;
        };
        code = (code * radix + digit).min(0x11_0000);
        len += 1;
    }
    if len == 0 {
        return None;
    }
    let semicolon = usize::from(digits.as_bytes().get(len) == Some(&b';'));
    Some((
        text.len() - digits.len() + len + semicolon,
        decode_numeric(code),
    ))
}

#[cfg(not(target_family = "wasm"))]
#[rustfmt::skip]
const ENTITIES: &str = concat!(
    "\0AElig;Æ\0AMP;&\0Aacute;Á\0Abreve;Ă\0Acirc;Â\0Acy;А\0Afr;𝔄\0Agrave;À\0Alpha;Α\0Amacr;Ā",
    "\0And;⩓\0Aogon;Ą\0Aopf;𝔸\0ApplyFunction;\u{2061}\0Aring;Å\0Ascr;𝒜\0Assign;≔\0Atilde;Ã",
    "\0Auml;Ä\0Backslash;∖\0Barv;⫧\0Barwed;⌆\0Bcy;Б\0Because;∵\0Bernoullis;ℬ\0Beta;Β\0Bfr;𝔅",
    "\0Bopf;𝔹\0Breve;˘\0Bscr;ℬ\0Bumpeq;≎\0CHcy;Ч\0COPY;©\0Cacute;Ć\0Cap;⋒\0CapitalDifferentialD;ⅅ",
    "\0Cayleys;ℭ\0Ccaron;Č\0Ccedil;Ç\0Ccirc;Ĉ\0Cconint;∰\0Cdot;Ċ\0Cedilla;¸\0CenterDot;·\0Cfr;ℭ",
    "\0Chi;Χ\0CircleDot;⊙\0CircleMinus;⊖\0CirclePlus;⊕\0CircleTimes;⊗\0ClockwiseContourIntegral;∲",
    "\0CloseCurlyDoubleQuote;”\0CloseCurlyQuote;’\0Colon;∷\0Colone;⩴\0Congruent;≡\0Conint;∯",
    "\0ContourIntegral;∮\0Copf;ℂ\0Coproduct;∐\0CounterClockwiseContourIntegral;∳\0Cross;⨯\0Cscr;𝒞",
    "\0Cup;⋓\0CupCap;≍\0DD;ⅅ\0DDotrahd;⤑\0DJcy;Ђ\0DScy;Ѕ\0DZcy;Џ\0Dagger;‡\0Darr;↡\0Dashv;⫤",
    "\0Dcaron;Ď\0Dcy;Д\0Del;∇\0Delta;Δ\0Dfr;𝔇\0DiacriticalAcute;´\0DiacriticalDot;˙",
    "\0DiacriticalDoubleAcute;˝\0DiacriticalGrave;`\0DiacriticalTilde;˜\0Diamond;⋄",
    "\0DifferentialD;ⅆ\0Dopf;𝔻\0Dot;¨\0DotDot;\u{20dc}\0DotEqual;≐\0DoubleContourIntegral;∯",
    "\0DoubleDot;¨\0DoubleDownArrow;⇓\0DoubleLeftArrow;⇐\0DoubleLeftRightArrow;⇔\0DoubleLeftTee;⫤",
    "\0DoubleLongLeftArrow;⟸\0DoubleLongLeftRightArrow;⟺\0DoubleLongRightArrow;⟹",
    "\0DoubleRightArrow;⇒\0DoubleRightTee;⊨\0DoubleUpArrow;⇑\0DoubleUpDownArrow;⇕",
    "\0DoubleVerticalBar;∥\0DownArrow;↓\0DownArrowBar;⤓\0DownArrowUpArrow;⇵\0DownBreve;\u{311}",
    "\0DownLeftRightVector;⥐\0DownLeftTeeVector;⥞\0DownLeftVector;↽\0DownLeftVectorBar;⥖",
    "\0DownRightTeeVector;⥟\0DownRightVector;⇁\0DownRightVectorBar;⥗\0DownTee;⊤\0DownTeeArrow;↧",
    "\0Downarrow;⇓\0Dscr;𝒟\0Dstrok;Đ\0ENG;Ŋ\0ETH;Ð\0Eacute;É\0Ecaron;Ě\0Ecirc;Ê\0Ecy;Э\0Edot;Ė",
    "\0Efr;𝔈\0Egrave;È\0Element;∈\0Emacr;Ē\0EmptySmallSquare;◻\0EmptyVerySmallSquare;▫\0Eogon;Ę",
    "\0Eopf;𝔼\0Epsilon;Ε\0Equal;⩵\0EqualTilde;≂\0Equilibrium;⇌\0Escr;ℰ\0Esim;⩳\0Eta;Η\0Euml;Ë",
    "\0Exists;∃\0ExponentialE;ⅇ\0Fcy;Ф\0Ffr;𝔉\0FilledSmallSquare;◼\0FilledVerySmallSquare;▪",
    "\0Fopf;𝔽\0ForAll;∀\0Fouriertrf;ℱ\0Fscr;ℱ\0GJcy;Ѓ\0GT;>\0Gamma;Γ\0Gammad;Ϝ\0Gbreve;Ğ",
    "\0Gcedil;Ģ\0Gcirc;Ĝ\0Gcy;Г\0Gdot;Ġ\0Gfr;𝔊\0Gg;⋙\0Gopf;𝔾\0GreaterEqual;≥\0GreaterEqualLess;⋛",
    "\0GreaterFullEqual;≧\0GreaterGreater;⪢\0GreaterLess;≷\0GreaterSlantEqual;⩾\0GreaterTilde;≳",
    "\0Gscr;𝒢\0Gt;≫\0HARDcy;Ъ\0Hacek;ˇ\0Hat;^\0Hcirc;Ĥ\0Hfr;ℌ\0HilbertSpace;ℋ\0Hopf;ℍ",
    "\0HorizontalLine;─\0Hscr;ℋ\0Hstrok;Ħ\0HumpDownHump;≎\0HumpEqual;≏\0IEcy;Е\0IJlig;Ĳ\0IOcy;Ё",
    "\0Iacute;Í\0Icirc;Î\0Icy;И\0Idot;İ\0Ifr;ℑ\0Igrave;Ì\0Im;ℑ\0Imacr;Ī\0ImaginaryI;ⅈ\0Implies;⇒",
    "\0Int;∬\0Integral;∫\0Intersection;⋂\0InvisibleComma;\u{2063}\0InvisibleTimes;\u{2062}",
    "\0Iogon;Į\0Iopf;𝕀\0Iota;Ι\0Iscr;ℐ\0Itilde;Ĩ\0Iukcy;І\0Iuml;Ï\0Jcirc;Ĵ\0Jcy;Й\0Jfr;𝔍\0Jopf;𝕁",
    "\0Jscr;𝒥\0Jsercy;Ј\0Jukcy;Є\0KHcy;Х\0KJcy;Ќ\0Kappa;Κ\0Kcedil;Ķ\0Kcy;К\0Kfr;𝔎\0Kopf;𝕂\0Kscr;𝒦",
    "\0LJcy;Љ\0LT;<\0Lacute;Ĺ\0Lambda;Λ\0Lang;⟪\0Laplacetrf;ℒ\0Larr;↞\0Lcaron;Ľ\0Lcedil;Ļ\0Lcy;Л",
    "\0LeftAngleBracket;⟨\0LeftArrow;←\0LeftArrowBar;⇤\0LeftArrowRightArrow;⇆\0LeftCeiling;⌈",
    "\0LeftDoubleBracket;⟦\0LeftDownTeeVector;⥡\0LeftDownVector;⇃\0LeftDownVectorBar;⥙",
    "\0LeftFloor;⌊\0LeftRightArrow;↔\0LeftRightVector;⥎\0LeftTee;⊣\0LeftTeeArrow;↤",
    "\0LeftTeeVector;⥚\0LeftTriangle;⊲\0LeftTriangleBar;⧏\0LeftTriangleEqual;⊴",
    "\0LeftUpDownVector;⥑\0LeftUpTeeVector;⥠\0LeftUpVector;↿\0LeftUpVectorBar;⥘\0LeftVector;↼",
    "\0LeftVectorBar;⥒\0Leftarrow;⇐\0Leftrightarrow;⇔\0LessEqualGreater;⋚\0LessFullEqual;≦",
    "\0LessGreater;≶\0LessLess;⪡\0LessSlantEqual;⩽\0LessTilde;≲\0Lfr;𝔏\0Ll;⋘\0Lleftarrow;⇚",
    "\0Lmidot;Ŀ\0LongLeftArrow;⟵\0LongLeftRightArrow;⟷\0LongRightArrow;⟶\0Longleftarrow;⟸",
    "\0Longleftrightarrow;⟺\0Longrightarrow;⟹\0Lopf;𝕃\0LowerLeftArrow;↙\0LowerRightArrow;↘",
    "\0Lscr;ℒ\0Lsh;↰\0Lstrok;Ł\0Lt;≪\0Map;⤅\0Mcy;М\0MediumSpace;\u{205f}\0Mellintrf;ℳ\0Mfr;𝔐",
    "\0MinusPlus;∓\0Mopf;𝕄\0Mscr;ℳ\0Mu;Μ\0NJcy;Њ\0Nacute;Ń\0Ncaron;Ň\0Ncedil;Ņ\0Ncy;Н",
    "\0NegativeMediumSpace;\u{200b}\0NegativeThickSpace;\u{200b}\0NegativeThinSpace;\u{200b}",
    "\0NegativeVeryThinSpace;\u{200b}\0NestedGreaterGreater;≫\0NestedLessLess;≪\0NewLine;\u{a}",
    "\0Nfr;𝔑\0NoBreak;\u{2060}\0NonBreakingSpace;\u{a0}\0Nopf;ℕ\0Not;⫬\0NotCongruent;≢",
    "\0NotCupCap;≭\0NotDoubleVerticalBar;∦\0NotElement;∉\0NotEqual;≠\0NotEqualTilde;≂\u{338}",
    "\0NotExists;∄\0NotGreater;≯\0NotGreaterEqual;≱\0NotGreaterFullEqual;≧\u{338}",
    "\0NotGreaterGreater;≫\u{338}\0NotGreaterLess;≹\0NotGreaterSlantEqual;⩾\u{338}",
    "\0NotGreaterTilde;≵\0NotHumpDownHump;≎\u{338}\0NotHumpEqual;≏\u{338}\0NotLeftTriangle;⋪",
    "\0NotLeftTriangleBar;⧏\u{338}\0NotLeftTriangleEqual;⋬\0NotLess;≮\0NotLessEqual;≰",
    "\0NotLessGreater;≸\0NotLessLess;≪\u{338}\0NotLessSlantEqual;⩽\u{338}\0NotLessTilde;≴",
    "\0NotNestedGreaterGreater;⪢\u{338}\0NotNestedLessLess;⪡\u{338}\0NotPrecedes;⊀",
    "\0NotPrecedesEqual;⪯\u{338}\0NotPrecedesSlantEqual;⋠\0NotReverseElement;∌",
    "\0NotRightTriangle;⋫\0NotRightTriangleBar;⧐\u{338}\0NotRightTriangleEqual;⋭",
    "\0NotSquareSubset;⊏\u{338}\0NotSquareSubsetEqual;⋢\0NotSquareSuperset;⊐\u{338}",
    "\0NotSquareSupersetEqual;⋣\0NotSubset;⊂\u{20d2}\0NotSubsetEqual;⊈\0NotSucceeds;⊁",
    "\0NotSucceedsEqual;⪰\u{338}\0NotSucceedsSlantEqual;⋡\0NotSucceedsTilde;≿\u{338}",
    "\0NotSuperset;⊃\u{20d2}\0NotSupersetEqual;⊉\0NotTilde;≁\0NotTildeEqual;≄",
    "\0NotTildeFullEqual;≇\0NotTildeTilde;≉\0NotVerticalBar;∤\0Nscr;𝒩\0Ntilde;Ñ\0Nu;Ν\0OElig;Œ",
    "\0Oacute;Ó\0Ocirc;Ô\0Ocy;О\0Odblac;Ő\0Ofr;𝔒\0Ograve;Ò\0Omacr;Ō\0Omega;Ω\0Omicron;Ο\0Oopf;𝕆",
    "\0OpenCurlyDoubleQuote;“\0OpenCurlyQuote;‘\0Or;⩔\0Oscr;𝒪\0Oslash;Ø\0Otilde;Õ\0Otimes;⨷",
    "\0Ouml;Ö\0OverBar;‾\0OverBrace;⏞\0OverBracket;⎴\0OverParenthesis;⏜\0PartialD;∂\0Pcy;П\0Pfr;𝔓",
    "\0Phi;Φ\0Pi;Π\0PlusMinus;±\0Poincareplane;ℌ\0Popf;ℙ\0Pr;⪻\0Precedes;≺\0PrecedesEqual;⪯",
    "\0PrecedesSlantEqual;≼\0PrecedesTilde;≾\0Prime;″\0Product;∏\0Proportion;∷\0Proportional;∝",
    "\0Pscr;𝒫\0Psi;Ψ\0QUOT;\"\0Qfr;𝔔\0Qopf;ℚ\0Qscr;𝒬\0RBarr;⤐\0REG;®\0Racute;Ŕ\0Rang;⟫\0Rarr;↠",
    "\0Rarrtl;⤖\0Rcaron;Ř\0Rcedil;Ŗ\0Rcy;Р\0Re;ℜ\0ReverseElement;∋\0ReverseEquilibrium;⇋",
    "\0ReverseUpEquilibrium;⥯\0Rfr;ℜ\0Rho;Ρ\0RightAngleBracket;⟩\0RightArrow;→\0RightArrowBar;⇥",
    "\0RightArrowLeftArrow;⇄\0RightCeiling;⌉\0RightDoubleBracket;⟧\0RightDownTeeVector;⥝",
    "\0RightDownVector;⇂\0RightDownVectorBar;⥕\0RightFloor;⌋\0RightTee;⊢\0RightTeeArrow;↦",
    "\0RightTeeVector;⥛\0RightTriangle;⊳\0RightTriangleBar;⧐\0RightTriangleEqual;⊵",
    "\0RightUpDownVector;⥏\0RightUpTeeVector;⥜\0RightUpVector;↾\0RightUpVectorBar;⥔",
    "\0RightVector;⇀\0RightVectorBar;⥓\0Rightarrow;⇒\0Ropf;ℝ\0RoundImplies;⥰\0Rrightarrow;⇛",
    "\0Rscr;ℛ\0Rsh;↱\0RuleDelayed;⧴\0SHCHcy;Щ\0SHcy;Ш\0SOFTcy;Ь\0Sacute;Ś\0Sc;⪼\0Scaron;Š",
    "\0Scedil;Ş\0Scirc;Ŝ\0Scy;С\0Sfr;𝔖\0ShortDownArrow;↓\0ShortLeftArrow;←\0ShortRightArrow;→",
    "\0ShortUpArrow;↑\0Sigma;Σ\0SmallCircle;∘\0Sopf;𝕊\0Sqrt;√\0Square;□\0SquareIntersection;⊓",
    "\0SquareSubset;⊏\0SquareSubsetEqual;⊑\0SquareSuperset;⊐\0SquareSupersetEqual;⊒",
    "\0SquareUnion;⊔\0Sscr;𝒮\0Star;⋆\0Sub;⋐\0Subset;⋐\0SubsetEqual;⊆\0Succeeds;≻\0SucceedsEqual;⪰",
    "\0SucceedsSlantEqual;≽\0SucceedsTilde;≿\0SuchThat;∋\0Sum;∑\0Sup;⋑\0Superset;⊃",
    "\0SupersetEqual;⊇\0Supset;⋑\0THORN;Þ\0TRADE;™\0TSHcy;Ћ\0TScy;Ц\0Tab;\u{9}\0Tau;Τ\0Tcaron;Ť",
    "\0Tcedil;Ţ\0Tcy;Т\0Tfr;𝔗\0Therefore;∴\0Theta;Θ\0ThickSpace;\u{205f}\u{200a}",
    "\0ThinSpace;\u{2009}\0Tilde;∼\0TildeEqual;≃\0TildeFullEqual;≅\0TildeTilde;≈\0Topf;𝕋",
    "\0TripleDot;\u{20db}\0Tscr;𝒯\0Tstrok;Ŧ\0Uacute;Ú\0Uarr;↟\0Uarrocir;⥉\0Ubrcy;Ў\0Ubreve;Ŭ",
    "\0Ucirc;Û\0Ucy;У\0Udblac;Ű\0Ufr;𝔘\0Ugrave;Ù\0Umacr;Ū\0UnderBar;_\0UnderBrace;⏟",
    "\0UnderBracket;⎵\0UnderParenthesis;⏝\0Union;⋃\0UnionPlus;⊎\0Uogon;Ų\0Uopf;𝕌\0UpArrow;↑",
    "\0UpArrowBar;⤒\0UpArrowDownArrow;⇅\0UpDownArrow;↕\0UpEquilibrium;⥮\0UpTee;⊥\0UpTeeArrow;↥",
    "\0Uparrow;⇑\0Updownarrow;⇕\0UpperLeftArrow;↖\0UpperRightArrow;↗\0Upsi;ϒ\0Upsilon;Υ\0Uring;Ů",
    "\0Uscr;𝒰\0Utilde;Ũ\0Uuml;Ü\0VDash;⊫\0Vbar;⫫\0Vcy;В\0Vdash;⊩\0Vdashl;⫦\0Vee;⋁\0Verbar;‖",
    "\0Vert;‖\0VerticalBar;∣\0VerticalLine;|\0VerticalSeparator;❘\0VerticalTilde;≀",
    "\0VeryThinSpace;\u{200a}\0Vfr;𝔙\0Vopf;𝕍\0Vscr;𝒱\0Vvdash;⊪\0Wcirc;Ŵ\0Wedge;⋀\0Wfr;𝔚\0Wopf;𝕎",
    "\0Wscr;𝒲\0Xfr;𝔛\0Xi;Ξ\0Xopf;𝕏\0Xscr;𝒳\0YAcy;Я\0YIcy;Ї\0YUcy;Ю\0Yacute;Ý\0Ycirc;Ŷ\0Ycy;Ы",
    "\0Yfr;𝔜\0Yopf;𝕐\0Yscr;𝒴\0Yuml;Ÿ\0ZHcy;Ж\0Zacute;Ź\0Zcaron;Ž\0Zcy;З\0Zdot;Ż",
    "\0ZeroWidthSpace;\u{200b}\0Zeta;Ζ\0Zfr;ℨ\0Zopf;ℤ\0Zscr;𝒵\0aacute;á\0abreve;ă\0ac;∾",
    "\0acE;∾\u{333}\0acd;∿\0acirc;â\0acute;´\0acy;а\0aelig;æ\0af;\u{2061}\0afr;𝔞\0agrave;à",
    "\0alefsym;ℵ\0aleph;ℵ\0alpha;α\0amacr;ā\0amalg;⨿\0amp;&\0and;∧\0andand;⩕\0andd;⩜\0andslope;⩘",
    "\0andv;⩚\0ang;∠\0ange;⦤\0angle;∠\0angmsd;∡\0angmsdaa;⦨\0angmsdab;⦩\0angmsdac;⦪\0angmsdad;⦫",
    "\0angmsdae;⦬\0angmsdaf;⦭\0angmsdag;⦮\0angmsdah;⦯\0angrt;∟\0angrtvb;⊾\0angrtvbd;⦝\0angsph;∢",
    "\0angst;Å\0angzarr;⍼\0aogon;ą\0aopf;𝕒\0ap;≈\0apE;⩰\0apacir;⩯\0ape;≊\0apid;≋\0apos;'",
    "\0approx;≈\0approxeq;≊\0aring;å\0ascr;𝒶\0ast;*\0asymp;≈\0asympeq;≍\0atilde;ã\0auml;ä",
    "\0awconint;∳\0awint;⨑\0bNot;⫭\0backcong;≌\0backepsilon;϶\0backprime;‵\0backsim;∽",
    "\0backsimeq;⋍\0barvee;⊽\0barwed;⌅\0barwedge;⌅\0bbrk;⎵\0bbrktbrk;⎶\0bcong;≌\0bcy;б\0bdquo;„",
    "\0becaus;∵\0because;∵\0bemptyv;⦰\0bepsi;϶\0bernou;ℬ\0beta;β\0beth;ℶ\0between;≬\0bfr;𝔟",
    "\0bigcap;⋂\0bigcirc;◯\0bigcup;⋃\0bigodot;⨀\0bigoplus;⨁\0bigotimes;⨂\0bigsqcup;⨆\0bigstar;★",
    "\0bigtriangledown;▽\0bigtriangleup;△\0biguplus;⨄\0bigvee;⋁\0bigwedge;⋀\0bkarow;⤍",
    "\0blacklozenge;⧫\0blacksquare;▪\0blacktriangle;▴\0blacktriangledown;▾\0blacktriangleleft;◂",
    "\0blacktriangleright;▸\0blank;␣\0blk12;▒\0blk14;░\0blk34;▓\0block;█\0bne;=\u{20e5}",
    "\0bnequiv;≡\u{20e5}\0bnot;⌐\0bopf;𝕓\0bot;⊥\0bottom;⊥\0bowtie;⋈\0boxDL;╗\0boxDR;╔\0boxDl;╖",
    "\0boxDr;╓\0boxH;═\0boxHD;╦\0boxHU;╩\0boxHd;╤\0boxHu;╧\0boxUL;╝\0boxUR;╚\0boxUl;╜\0boxUr;╙",
    "\0boxV;║\0boxVH;╬\0boxVL;╣\0boxVR;╠\0boxVh;╫\0boxVl;╢\0boxVr;╟\0boxbox;⧉\0boxdL;╕\0boxdR;╒",
    "\0boxdl;┐\0boxdr;┌\0boxh;─\0boxhD;╥\0boxhU;╨\0boxhd;┬\0boxhu;┴\0boxminus;⊟\0boxplus;⊞",
    "\0boxtimes;⊠\0boxuL;╛\0boxuR;╘\0boxul;┘\0boxur;└\0boxv;│\0boxvH;╪\0boxvL;╡\0boxvR;╞\0boxvh;┼",
    "\0boxvl;┤\0boxvr;├\0bprime;‵\0breve;˘\0brvbar;¦\0bscr;𝒷\0bsemi;⁏\0bsim;∽\0bsime;⋍\0bsol;\\",
    "\0bsolb;⧅\0bsolhsub;⟈\0bull;•\0bullet;•\0bump;≎\0bumpE;⪮\0bumpe;≏\0bumpeq;≏\0cacute;ć\0cap;∩",
    "\0capand;⩄\0capbrcup;⩉\0capcap;⩋\0capcup;⩇\0capdot;⩀\0caps;∩\u{fe00}\0caret;⁁\0caron;ˇ",
    "\0ccaps;⩍\0ccaron;č\0ccedil;ç\0ccirc;ĉ\0ccups;⩌\0ccupssm;⩐\0cdot;ċ\0cedil;¸\0cemptyv;⦲",
    "\0cent;¢\0centerdot;·\0cfr;𝔠\0chcy;ч\0check;✓\0checkmark;✓\0chi;χ\0cir;○\0cirE;⧃\0circ;ˆ",
    "\0circeq;≗\0circlearrowleft;↺\0circlearrowright;↻\0circledR;®\0circledS;Ⓢ\0circledast;⊛",
    "\0circledcirc;⊚\0circleddash;⊝\0cire;≗\0cirfnint;⨐\0cirmid;⫯\0cirscir;⧂\0clubs;♣\0clubsuit;♣",
    "\0colon;:\0colone;≔\0coloneq;≔\0comma;,\0commat;@\0comp;∁\0compfn;∘\0complement;∁",
    "\0complexes;ℂ\0cong;≅\0congdot;⩭\0conint;∮\0copf;𝕔\0coprod;∐\0copy;©\0copysr;℗\0crarr;↵",
    "\0cross;✗\0cscr;𝒸\0csub;⫏\0csube;⫑\0csup;⫐\0csupe;⫒\0ctdot;⋯\0cudarrl;⤸\0cudarrr;⤵\0cuepr;⋞",
    "\0cuesc;⋟\0cularr;↶\0cularrp;⤽\0cup;∪\0cupbrcap;⩈\0cupcap;⩆\0cupcup;⩊\0cupdot;⊍\0cupor;⩅",
    "\0cups;∪\u{fe00}\0curarr;↷\0curarrm;⤼\0curlyeqprec;⋞\0curlyeqsucc;⋟\0curlyvee;⋎",
    "\0curlywedge;⋏\0curren;¤\0curvearrowleft;↶\0curvearrowright;↷\0cuvee;⋎\0cuwed;⋏\0cwconint;∲",
    "\0cwint;∱\0cylcty;⌭\0dArr;⇓\0dHar;⥥\0dagger;†\0daleth;ℸ\0darr;↓\0dash;‐\0dashv;⊣\0dbkarow;⤏",
    "\0dblac;˝\0dcaron;ď\0dcy;д\0dd;ⅆ\0ddagger;‡\0ddarr;⇊\0ddotseq;⩷\0deg;°\0delta;δ\0demptyv;⦱",
    "\0dfisht;⥿\0dfr;𝔡\0dharl;⇃\0dharr;⇂\0diam;⋄\0diamond;⋄\0diamondsuit;♦\0diams;♦\0die;¨",
    "\0digamma;ϝ\0disin;⋲\0div;÷\0divide;÷\0divideontimes;⋇\0divonx;⋇\0djcy;ђ\0dlcorn;⌞\0dlcrop;⌍",
    "\0dollar;$\0dopf;𝕕\0dot;˙\0doteq;≐\0doteqdot;≑\0dotminus;∸\0dotplus;∔\0dotsquare;⊡",
    "\0doublebarwedge;⌆\0downarrow;↓\0downdownarrows;⇊\0downharpoonleft;⇃\0downharpoonright;⇂",
    "\0drbkarow;⤐\0drcorn;⌟\0drcrop;⌌\0dscr;𝒹\0dscy;ѕ\0dsol;⧶\0dstrok;đ\0dtdot;⋱\0dtri;▿\0dtrif;▾",
    "\0duarr;⇵\0duhar;⥯\0dwangle;⦦\0dzcy;џ\0dzigrarr;⟿\0eDDot;⩷\0eDot;≑\0eacute;é\0easter;⩮",
    "\0ecaron;ě\0ecir;≖\0ecirc;ê\0ecolon;≕\0ecy;э\0edot;ė\0ee;ⅇ\0efDot;≒\0efr;𝔢\0eg;⪚\0egrave;è",
    "\0egs;⪖\0egsdot;⪘\0el;⪙\0elinters;⏧\0ell;ℓ\0els;⪕\0elsdot;⪗\0emacr;ē\0empty;∅\0emptyset;∅",
    "\0emptyv;∅\0emsp;\u{2003}\0emsp13;\u{2004}\0emsp14;\u{2005}\0eng;ŋ\0ensp;\u{2002}\0eogon;ę",
    "\0eopf;𝕖\0epar;⋕\0eparsl;⧣\0eplus;⩱\0epsi;ε\0epsilon;ε\0epsiv;ϵ\0eqcirc;≖\0eqcolon;≕",
    "\0eqsim;≂\0eqslantgtr;⪖\0eqslantless;⪕\0equals;=\0equest;≟\0equiv;≡\0equivDD;⩸\0eqvparsl;⧥",
    "\0erDot;≓\0erarr;⥱\0escr;ℯ\0esdot;≐\0esim;≂\0eta;η\0eth;ð\0euml;ë\0euro;€\0excl;!\0exist;∃",
    "\0expectation;ℰ\0exponentiale;ⅇ\0fallingdotseq;≒\0fcy;ф\0female;♀\0ffilig;ﬃ\0fflig;ﬀ",
    "\0ffllig;ﬄ\0ffr;𝔣\0filig;ﬁ\0fjlig;fj\0flat;♭\0fllig;ﬂ\0fltns;▱\0fnof;ƒ\0fopf;𝕗\0forall;∀",
    "\0fork;⋔\0forkv;⫙\0fpartint;⨍\0frac12;½\0frac13;⅓\0frac14;¼\0frac15;⅕\0frac16;⅙\0frac18;⅛",
    "\0frac23;⅔\0frac25;⅖\0frac34;¾\0frac35;⅗\0frac38;⅜\0frac45;⅘\0frac56;⅚\0frac58;⅝\0frac78;⅞",
    "\0frasl;⁄\0frown;⌢\0fscr;𝒻\0gE;≧\0gEl;⪌\0gacute;ǵ\0gamma;γ\0gammad;ϝ\0gap;⪆\0gbreve;ğ",
    "\0gcirc;ĝ\0gcy;г\0gdot;ġ\0ge;≥\0gel;⋛\0geq;≥\0geqq;≧\0geqslant;⩾\0ges;⩾\0gescc;⪩\0gesdot;⪀",
    "\0gesdoto;⪂\0gesdotol;⪄\0gesl;⋛\u{fe00}\0gesles;⪔\0gfr;𝔤\0gg;≫\0ggg;⋙\0gimel;ℷ\0gjcy;ѓ\0gl;≷",
    "\0glE;⪒\0gla;⪥\0glj;⪤\0gnE;≩\0gnap;⪊\0gnapprox;⪊\0gne;⪈\0gneq;⪈\0gneqq;≩\0gnsim;⋧\0gopf;𝕘",
    "\0grave;`\0gscr;ℊ\0gsim;≳\0gsime;⪎\0gsiml;⪐\0gt;>\0gtcc;⪧\0gtcir;⩺\0gtdot;⋗\0gtlPar;⦕",
    "\0gtquest;⩼\0gtrapprox;⪆\0gtrarr;⥸\0gtrdot;⋗\0gtreqless;⋛\0gtreqqless;⪌\0gtrless;≷\0gtrsim;≳",
    "\0gvertneqq;≩\u{fe00}\0gvnE;≩\u{fe00}\0hArr;⇔\0hairsp;\u{200a}\0half;½\0hamilt;ℋ\0hardcy;ъ",
    "\0harr;↔\0harrcir;⥈\0harrw;↭\0hbar;ℏ\0hcirc;ĥ\0hearts;♥\0heartsuit;♥\0hellip;…\0hercon;⊹",
    "\0hfr;𝔥\0hksearow;⤥\0hkswarow;⤦\0hoarr;⇿\0homtht;∻\0hookleftarrow;↩\0hookrightarrow;↪",
    "\0hopf;𝕙\0horbar;―\0hscr;𝒽\0hslash;ℏ\0hstrok;ħ\0hybull;⁃\0hyphen;‐\0iacute;í\0ic;\u{2063}",
    "\0icirc;î\0icy;и\0iecy;е\0iexcl;¡\0iff;⇔\0ifr;𝔦\0igrave;ì\0ii;ⅈ\0iiiint;⨌\0iiint;∭\0iinfin;⧜",
    "\0iiota;℩\0ijlig;ĳ\0imacr;ī\0image;ℑ\0imagline;ℐ\0imagpart;ℑ\0imath;ı\0imof;⊷\0imped;Ƶ\0in;∈",
    "\0incare;℅\0infin;∞\0infintie;⧝\0inodot;ı\0int;∫\0intcal;⊺\0integers;ℤ\0intercal;⊺",
    "\0intlarhk;⨗\0intprod;⨼\0iocy;ё\0iogon;į\0iopf;𝕚\0iota;ι\0iprod;⨼\0iquest;¿\0iscr;𝒾\0isin;∈",
    "\0isinE;⋹\0isindot;⋵\0isins;⋴\0isinsv;⋳\0isinv;∈\0it;\u{2062}\0itilde;ĩ\0iukcy;і\0iuml;ï",
    "\0jcirc;ĵ\0jcy;й\0jfr;𝔧\0jmath;ȷ\0jopf;𝕛\0jscr;𝒿\0jsercy;ј\0jukcy;є\0kappa;κ\0kappav;ϰ",
    "\0kcedil;ķ\0kcy;к\0kfr;𝔨\0kgreen;ĸ\0khcy;х\0kjcy;ќ\0kopf;𝕜\0kscr;𝓀\0lAarr;⇚\0lArr;⇐",
    "\0lAtail;⤛\0lBarr;⤎\0lE;≦\0lEg;⪋\0lHar;⥢\0lacute;ĺ\0laemptyv;⦴\0lagran;ℒ\0lambda;λ\0lang;⟨",
    "\0langd;⦑\0langle;⟨\0lap;⪅\0laquo;«\0larr;←\0larrb;⇤\0larrbfs;⤟\0larrfs;⤝\0larrhk;↩",
    "\0larrlp;↫\0larrpl;⤹\0larrsim;⥳\0larrtl;↢\0lat;⪫\0latail;⤙\0late;⪭\0lates;⪭\u{fe00}\0lbarr;⤌",
    "\0lbbrk;❲\0lbrace;{\0lbrack;[\0lbrke;⦋\0lbrksld;⦏\0lbrkslu;⦍\0lcaron;ľ\0lcedil;ļ\0lceil;⌈",
    "\0lcub;{\0lcy;л\0ldca;⤶\0ldquo;“\0ldquor;„\0ldrdhar;⥧\0ldrushar;⥋\0ldsh;↲\0le;≤\0leftarrow;←",
    "\0leftarrowtail;↢\0leftharpoondown;↽\0leftharpoonup;↼\0leftleftarrows;⇇\0leftrightarrow;↔",
    "\0leftrightarrows;⇆\0leftrightharpoons;⇋\0leftrightsquigarrow;↭\0leftthreetimes;⋋\0leg;⋚",
    "\0leq;≤\0leqq;≦\0leqslant;⩽\0les;⩽\0lescc;⪨\0lesdot;⩿\0lesdoto;⪁\0lesdotor;⪃\0lesg;⋚\u{fe00}",
    "\0lesges;⪓\0lessapprox;⪅\0lessdot;⋖\0lesseqgtr;⋚\0lesseqqgtr;⪋\0lessgtr;≶\0lesssim;≲",
    "\0lfisht;⥼\0lfloor;⌊\0lfr;𝔩\0lg;≶\0lgE;⪑\0lhard;↽\0lharu;↼\0lharul;⥪\0lhblk;▄\0ljcy;љ\0ll;≪",
    "\0llarr;⇇\0llcorner;⌞\0llhard;⥫\0lltri;◺\0lmidot;ŀ\0lmoust;⎰\0lmoustache;⎰\0lnE;≨\0lnap;⪉",
    "\0lnapprox;⪉\0lne;⪇\0lneq;⪇\0lneqq;≨\0lnsim;⋦\0loang;⟬\0loarr;⇽\0lobrk;⟦\0longleftarrow;⟵",
    "\0longleftrightarrow;⟷\0longmapsto;⟼\0longrightarrow;⟶\0looparrowleft;↫\0looparrowright;↬",
    "\0lopar;⦅\0lopf;𝕝\0loplus;⨭\0lotimes;⨴\0lowast;∗\0lowbar;_\0loz;◊\0lozenge;◊\0lozf;⧫\0lpar;(",
    "\0lparlt;⦓\0lrarr;⇆\0lrcorner;⌟\0lrhar;⇋\0lrhard;⥭\0lrm;\u{200e}\0lrtri;⊿\0lsaquo;‹\0lscr;𝓁",
    "\0lsh;↰\0lsim;≲\0lsime;⪍\0lsimg;⪏\0lsqb;[\0lsquo;‘\0lsquor;‚\0lstrok;ł\0lt;<\0ltcc;⪦",
    "\0ltcir;⩹\0ltdot;⋖\0lthree;⋋\0ltimes;⋉\0ltlarr;⥶\0ltquest;⩻\0ltrPar;⦖\0ltri;◃\0ltrie;⊴",
    "\0ltrif;◂\0lurdshar;⥊\0luruhar;⥦\0lvertneqq;≨\u{fe00}\0lvnE;≨\u{fe00}\0mDDot;∺\0macr;¯",
    "\0male;♂\0malt;✠\0maltese;✠\0map;↦\0mapsto;↦\0mapstodown;↧\0mapstoleft;↤\0mapstoup;↥",
    "\0marker;▮\0mcomma;⨩\0mcy;м\0mdash;—\0measuredangle;∡\0mfr;𝔪\0mho;℧\0micro;µ\0mid;∣",
    "\0midast;*\0midcir;⫰\0middot;·\0minus;−\0minusb;⊟\0minusd;∸\0minusdu;⨪\0mlcp;⫛\0mldr;…",
    "\0mnplus;∓\0models;⊧\0mopf;𝕞\0mp;∓\0mscr;𝓂\0mstpos;∾\0mu;μ\0multimap;⊸\0mumap;⊸",
    "\0nGg;⋙\u{338}\0nGt;≫\u{20d2}\0nGtv;≫\u{338}\0nLeftarrow;⇍\0nLeftrightarrow;⇎\0nLl;⋘\u{338}",
    "\0nLt;≪\u{20d2}\0nLtv;≪\u{338}\0nRightarrow;⇏\0nVDash;⊯\0nVdash;⊮\0nabla;∇\0nacute;ń",
    "\0nang;∠\u{20d2}\0nap;≉\0napE;⩰\u{338}\0napid;≋\u{338}\0napos;ŉ\0napprox;≉\0natur;♮",
    "\0natural;♮\0naturals;ℕ\0nbsp;\u{a0}\0nbump;≎\u{338}\0nbumpe;≏\u{338}\0ncap;⩃\0ncaron;ň",
    "\0ncedil;ņ\0ncong;≇\0ncongdot;⩭\u{338}\0ncup;⩂\0ncy;н\0ndash;–\0ne;≠\0neArr;⇗\0nearhk;⤤",
    "\0nearr;↗\0nearrow;↗\0nedot;≐\u{338}\0nequiv;≢\0nesear;⤨\0nesim;≂\u{338}\0nexist;∄",
    "\0nexists;∄\0nfr;𝔫\0ngE;≧\u{338}\0nge;≱\0ngeq;≱\0ngeqq;≧\u{338}\0ngeqslant;⩾\u{338}",
    "\0nges;⩾\u{338}\0ngsim;≵\0ngt;≯\0ngtr;≯\0nhArr;⇎\0nharr;↮\0nhpar;⫲\0ni;∋\0nis;⋼\0nisd;⋺",
    "\0niv;∋\0njcy;њ\0nlArr;⇍\0nlE;≦\u{338}\0nlarr;↚\0nldr;‥\0nle;≰\0nleftarrow;↚",
    "\0nleftrightarrow;↮\0nleq;≰\0nleqq;≦\u{338}\0nleqslant;⩽\u{338}\0nles;⩽\u{338}\0nless;≮",
    "\0nlsim;≴\0nlt;≮\0nltri;⋪\0nltrie;⋬\0nmid;∤\0nopf;𝕟\0not;¬\0notin;∉\0notinE;⋹\u{338}",
    "\0notindot;⋵\u{338}\0notinva;∉\0notinvb;⋷\0notinvc;⋶\0notni;∌\0notniva;∌\0notnivb;⋾",
    "\0notnivc;⋽\0npar;∦\0nparallel;∦\0nparsl;⫽\u{20e5}\0npart;∂\u{338}\0npolint;⨔\0npr;⊀",
    "\0nprcue;⋠\0npre;⪯\u{338}\0nprec;⊀\0npreceq;⪯\u{338}\0nrArr;⇏\0nrarr;↛\0nrarrc;⤳\u{338}",
    "\0nrarrw;↝\u{338}\0nrightarrow;↛\0nrtri;⋫\0nrtrie;⋭\0nsc;⊁\0nsccue;⋡\0nsce;⪰\u{338}\0nscr;𝓃",
    "\0nshortmid;∤\0nshortparallel;∦\0nsim;≁\0nsime;≄\0nsimeq;≄\0nsmid;∤\0nspar;∦\0nsqsube;⋢",
    "\0nsqsupe;⋣\0nsub;⊄\0nsubE;⫅\u{338}\0nsube;⊈\0nsubset;⊂\u{20d2}\0nsubseteq;⊈",
    "\0nsubseteqq;⫅\u{338}\0nsucc;⊁\0nsucceq;⪰\u{338}\0nsup;⊅\0nsupE;⫆\u{338}\0nsupe;⊉",
    "\0nsupset;⊃\u{20d2}\0nsupseteq;⊉\0nsupseteqq;⫆\u{338}\0ntgl;≹\0ntilde;ñ\0ntlg;≸",
    "\0ntriangleleft;⋪\0ntrianglelefteq;⋬\0ntriangleright;⋫\0ntrianglerighteq;⋭\0nu;ν\0num;#",
    "\0numero;№\0numsp;\u{2007}\0nvDash;⊭\0nvHarr;⤄\0nvap;≍\u{20d2}\0nvdash;⊬\0nvge;≥\u{20d2}",
    "\0nvgt;>\u{20d2}\0nvinfin;⧞\0nvlArr;⤂\0nvle;≤\u{20d2}\0nvlt;<\u{20d2}\0nvltrie;⊴\u{20d2}",
    "\0nvrArr;⤃\0nvrtrie;⊵\u{20d2}\0nvsim;∼\u{20d2}\0nwArr;⇖\0nwarhk;⤣\0nwarr;↖\0nwarrow;↖",
    "\0nwnear;⤧\0oS;Ⓢ\0oacute;ó\0oast;⊛\0ocir;⊚\0ocirc;ô\0ocy;о\0odash;⊝\0odblac;ő\0odiv;⨸",
    "\0odot;⊙\0odsold;⦼\0oelig;œ\0ofcir;⦿\0ofr;𝔬\0ogon;˛\0ograve;ò\0ogt;⧁\0ohbar;⦵\0ohm;Ω\0oint;∮",
    "\0olarr;↺\0olcir;⦾\0olcross;⦻\0oline;‾\0olt;⧀\0omacr;ō\0omega;ω\0omicron;ο\0omid;⦶\0ominus;⊖",
    "\0oopf;𝕠\0opar;⦷\0operp;⦹\0oplus;⊕\0or;∨\0orarr;↻\0ord;⩝\0order;ℴ\0orderof;ℴ\0ordf;ª\0ordm;º",
    "\0origof;⊶\0oror;⩖\0orslope;⩗\0orv;⩛\0oscr;ℴ\0oslash;ø\0osol;⊘\0otilde;õ\0otimes;⊗",
    "\0otimesas;⨶\0ouml;ö\0ovbar;⌽\0par;∥\0para;¶\0parallel;∥\0parsim;⫳\0parsl;⫽\0part;∂\0pcy;п",
    "\0percnt;%\0period;.\0permil;‰\0perp;⊥\0pertenk;‱\0pfr;𝔭\0phi;φ\0phiv;ϕ\0phmmat;ℳ\0phone;☎",
    "\0pi;π\0pitchfork;⋔\0piv;ϖ\0planck;ℏ\0planckh;ℎ\0plankv;ℏ\0plus;+\0plusacir;⨣\0plusb;⊞",
    "\0pluscir;⨢\0plusdo;∔\0plusdu;⨥\0pluse;⩲\0plusmn;±\0plussim;⨦\0plustwo;⨧\0pm;±\0pointint;⨕",
    "\0popf;𝕡\0pound;£\0pr;≺\0prE;⪳\0prap;⪷\0prcue;≼\0pre;⪯\0prec;≺\0precapprox;⪷\0preccurlyeq;≼",
    "\0preceq;⪯\0precnapprox;⪹\0precneqq;⪵\0precnsim;⋨\0precsim;≾\0prime;′\0primes;ℙ\0prnE;⪵",
    "\0prnap;⪹\0prnsim;⋨\0prod;∏\0profalar;⌮\0profline;⌒\0profsurf;⌓\0prop;∝\0propto;∝\0prsim;≾",
    "\0prurel;⊰\0pscr;𝓅\0psi;ψ\0puncsp;\u{2008}\0qfr;𝔮\0qint;⨌\0qopf;𝕢\0qprime;⁗\0qscr;𝓆",
    "\0quaternions;ℍ\0quatint;⨖\0quest;?\0questeq;≟\0quot;\"\0rAarr;⇛\0rArr;⇒\0rAtail;⤜\0rBarr;⤏",
    "\0rHar;⥤\0race;∽\u{331}\0racute;ŕ\0radic;√\0raemptyv;⦳\0rang;⟩\0rangd;⦒\0range;⦥\0rangle;⟩",
    "\0raquo;»\0rarr;→\0rarrap;⥵\0rarrb;⇥\0rarrbfs;⤠\0rarrc;⤳\0rarrfs;⤞\0rarrhk;↪\0rarrlp;↬",
    "\0rarrpl;⥅\0rarrsim;⥴\0rarrtl;↣\0rarrw;↝\0ratail;⤚\0ratio;∶\0rationals;ℚ\0rbarr;⤍\0rbbrk;❳",
    "\0rbrace;}\0rbrack;]\0rbrke;⦌\0rbrksld;⦎\0rbrkslu;⦐\0rcaron;ř\0rcedil;ŗ\0rceil;⌉\0rcub;}",
    "\0rcy;р\0rdca;⤷\0rdldhar;⥩\0rdquo;”\0rdquor;”\0rdsh;↳\0real;ℜ\0realine;ℛ\0realpart;ℜ",
    "\0reals;ℝ\0rect;▭\0reg;®\0rfisht;⥽\0rfloor;⌋\0rfr;𝔯\0rhard;⇁\0rharu;⇀\0rharul;⥬\0rho;ρ",
    "\0rhov;ϱ\0rightarrow;→\0rightarrowtail;↣\0rightharpoondown;⇁\0rightharpoonup;⇀",
    "\0rightleftarrows;⇄\0rightleftharpoons;⇌\0rightrightarrows;⇉\0rightsquigarrow;↝",
    "\0rightthreetimes;⋌\0ring;˚\0risingdotseq;≓\0rlarr;⇄\0rlhar;⇌\0rlm;\u{200f}\0rmoust;⎱",
    "\0rmoustache;⎱\0rnmid;⫮\0roang;⟭\0roarr;⇾\0robrk;⟧\0ropar;⦆\0ropf;𝕣\0roplus;⨮\0rotimes;⨵",
    "\0rpar;)\0rpargt;⦔\0rppolint;⨒\0rrarr;⇉\0rsaquo;›\0rscr;𝓇\0rsh;↱\0rsqb;]\0rsquo;’\0rsquor;’",
    "\0rthree;⋌\0rtimes;⋊\0rtri;▹\0rtrie;⊵\0rtrif;▸\0rtriltri;⧎\0ruluhar;⥨\0rx;℞\0sacute;ś",
    "\0sbquo;‚\0sc;≻\0scE;⪴\0scap;⪸\0scaron;š\0sccue;≽\0sce;⪰\0scedil;ş\0scirc;ŝ\0scnE;⪶\0scnap;⪺",
    "\0scnsim;⋩\0scpolint;⨓\0scsim;≿\0scy;с\0sdot;⋅\0sdotb;⊡\0sdote;⩦\0seArr;⇘\0searhk;⤥\0searr;↘",
    "\0searrow;↘\0sect;§\0semi;;\0seswar;⤩\0setminus;∖\0setmn;∖\0sext;✶\0sfr;𝔰\0sfrown;⌢\0sharp;♯",
    "\0shchcy;щ\0shcy;ш\0shortmid;∣\0shortparallel;∥\0shy;\u{ad}\0sigma;σ\0sigmaf;ς\0sigmav;ς",
    "\0sim;∼\0simdot;⩪\0sime;≃\0simeq;≃\0simg;⪞\0simgE;⪠\0siml;⪝\0simlE;⪟\0simne;≆\0simplus;⨤",
    "\0simrarr;⥲\0slarr;←\0smallsetminus;∖\0smashp;⨳\0smeparsl;⧤\0smid;∣\0smile;⌣\0smt;⪪\0smte;⪬",
    "\0smtes;⪬\u{fe00}\0softcy;ь\0sol;/\0solb;⧄\0solbar;⌿\0sopf;𝕤\0spades;♠\0spadesuit;♠\0spar;∥",
    "\0sqcap;⊓\0sqcaps;⊓\u{fe00}\0sqcup;⊔\0sqcups;⊔\u{fe00}\0sqsub;⊏\0sqsube;⊑\0sqsubset;⊏",
    "\0sqsubseteq;⊑\0sqsup;⊐\0sqsupe;⊒\0sqsupset;⊐\0sqsupseteq;⊒\0squ;□\0square;□\0squarf;▪",
    "\0squf;▪\0srarr;→\0sscr;𝓈\0ssetmn;∖\0ssmile;⌣\0sstarf;⋆\0star;☆\0starf;★\0straightepsilon;ϵ",
    "\0straightphi;ϕ\0strns;¯\0sub;⊂\0subE;⫅\0subdot;⪽\0sube;⊆\0subedot;⫃\0submult;⫁\0subnE;⫋",
    "\0subne;⊊\0subplus;⪿\0subrarr;⥹\0subset;⊂\0subseteq;⊆\0subseteqq;⫅\0subsetneq;⊊",
    "\0subsetneqq;⫋\0subsim;⫇\0subsub;⫕\0subsup;⫓\0succ;≻\0succapprox;⪸\0succcurlyeq;≽\0succeq;⪰",
    "\0succnapprox;⪺\0succneqq;⪶\0succnsim;⋩\0succsim;≿\0sum;∑\0sung;♪\0sup;⊃\0sup1;¹\0sup2;²",
    "\0sup3;³\0supE;⫆\0supdot;⪾\0supdsub;⫘\0supe;⊇\0supedot;⫄\0suphsol;⟉\0suphsub;⫗\0suplarr;⥻",
    "\0supmult;⫂\0supnE;⫌\0supne;⊋\0supplus;⫀\0supset;⊃\0supseteq;⊇\0supseteqq;⫆\0supsetneq;⊋",
    "\0supsetneqq;⫌\0supsim;⫈\0supsub;⫔\0supsup;⫖\0swArr;⇙\0swarhk;⤦\0swarr;↙\0swarrow;↙",
    "\0swnwar;⤪\0szlig;ß\0target;⌖\0tau;τ\0tbrk;⎴\0tcaron;ť\0tcedil;ţ\0tcy;т\0tdot;\u{20db}",
    "\0telrec;⌕\0tfr;𝔱\0there4;∴\0therefore;∴\0theta;θ\0thetasym;ϑ\0thetav;ϑ\0thickapprox;≈",
    "\0thicksim;∼\0thinsp;\u{2009}\0thkap;≈\0thksim;∼\0thorn;þ\0tilde;˜\0times;×\0timesb;⊠",
    "\0timesbar;⨱\0timesd;⨰\0tint;∭\0toea;⤨\0top;⊤\0topbot;⌶\0topcir;⫱\0topf;𝕥\0topfork;⫚\0tosa;⤩",
    "\0tprime;‴\0trade;™\0triangle;▵\0triangledown;▿\0triangleleft;◃\0trianglelefteq;⊴",
    "\0triangleq;≜\0triangleright;▹\0trianglerighteq;⊵\0tridot;◬\0trie;≜\0triminus;⨺\0triplus;⨹",
    "\0trisb;⧍\0tritime;⨻\0trpezium;⏢\0tscr;𝓉\0tscy;ц\0tshcy;ћ\0tstrok;ŧ\0twixt;≬",
    "\0twoheadleftarrow;↞\0twoheadrightarrow;↠\0uArr;⇑\0uHar;⥣\0uacute;ú\0uarr;↑\0ubrcy;ў",
    "\0ubreve;ŭ\0ucirc;û\0ucy;у\0udarr;⇅\0udblac;ű\0udhar;⥮\0ufisht;⥾\0ufr;𝔲\0ugrave;ù\0uharl;↿",
    "\0uharr;↾\0uhblk;▀\0ulcorn;⌜\0ulcorner;⌜\0ulcrop;⌏\0ultri;◸\0umacr;ū\0uml;¨\0uogon;ų\0uopf;𝕦",
    "\0uparrow;↑\0updownarrow;↕\0upharpoonleft;↿\0upharpoonright;↾\0uplus;⊎\0upsi;υ\0upsih;ϒ",
    "\0upsilon;υ\0upuparrows;⇈\0urcorn;⌝\0urcorner;⌝\0urcrop;⌎\0uring;ů\0urtri;◹\0uscr;𝓊\0utdot;⋰",
    "\0utilde;ũ\0utri;▵\0utrif;▴\0uuarr;⇈\0uuml;ü\0uwangle;⦧\0vArr;⇕\0vBar;⫨\0vBarv;⫩\0vDash;⊨",
    "\0vangrt;⦜\0varepsilon;ϵ\0varkappa;ϰ\0varnothing;∅\0varphi;ϕ\0varpi;ϖ\0varpropto;∝\0varr;↕",
    "\0varrho;ϱ\0varsigma;ς\0varsubsetneq;⊊\u{fe00}\0varsubsetneqq;⫋\u{fe00}",
    "\0varsupsetneq;⊋\u{fe00}\0varsupsetneqq;⫌\u{fe00}\0vartheta;ϑ\0vartriangleleft;⊲",
    "\0vartriangleright;⊳\0vcy;в\0vdash;⊢\0vee;∨\0veebar;⊻\0veeeq;≚\0vellip;⋮\0verbar;|\0vert;|",
    "\0vfr;𝔳\0vltri;⊲\0vnsub;⊂\u{20d2}\0vnsup;⊃\u{20d2}\0vopf;𝕧\0vprop;∝\0vrtri;⊳\0vscr;𝓋",
    "\0vsubnE;⫋\u{fe00}\0vsubne;⊊\u{fe00}\0vsupnE;⫌\u{fe00}\0vsupne;⊋\u{fe00}\0vzigzag;⦚\0wcirc;ŵ",
    "\0wedbar;⩟\0wedge;∧\0wedgeq;≙\0weierp;℘\0wfr;𝔴\0wopf;𝕨\0wp;℘\0wr;≀\0wreath;≀\0wscr;𝓌\0xcap;⋂",
    "\0xcirc;◯\0xcup;⋃\0xdtri;▽\0xfr;𝔵\0xhArr;⟺\0xharr;⟷\0xi;ξ\0xlArr;⟸\0xlarr;⟵\0xmap;⟼\0xnis;⋻",
    "\0xodot;⨀\0xopf;𝕩\0xoplus;⨁\0xotime;⨂\0xrArr;⟹\0xrarr;⟶\0xscr;𝓍\0xsqcup;⨆\0xuplus;⨄\0xutri;△",
    "\0xvee;⋁\0xwedge;⋀\0yacute;ý\0yacy;я\0ycirc;ŷ\0ycy;ы\0yen;¥\0yfr;𝔶\0yicy;ї\0yopf;𝕪\0yscr;𝓎",
    "\0yucy;ю\0yuml;ÿ\0zacute;ź\0zcaron;ž\0zcy;з\0zdot;ż\0zeetrf;ℨ\0zeta;ζ\0zfr;𝔷\0zhcy;ж",
    "\0zigrarr;⇝\0zopf;𝕫\0zscr;𝓏\0zwj;\u{200d}\0zwnj;\u{200c}",
);

/// The named references that WHATWG HTML also matches without `;`, stored as sorted
/// `\0<name>;<value>` records so legacy decoding does not depend on `ENTITIES`.
#[rustfmt::skip]
const LEGACY_ENTITIES: &str = concat!(
    "\0AElig;Æ\0AMP;&\0Aacute;Á\0Acirc;Â\0Agrave;À\0Aring;Å\0Atilde;Ã\0Auml;Ä\0COPY;©\0Ccedil;Ç",
    "\0ETH;Ð\0Eacute;É\0Ecirc;Ê\0Egrave;È\0Euml;Ë\0GT;>\0Iacute;Í\0Icirc;Î\0Igrave;Ì\0Iuml;Ï",
    "\0LT;<\0Ntilde;Ñ\0Oacute;Ó\0Ocirc;Ô\0Ograve;Ò\0Oslash;Ø\0Otilde;Õ\0Ouml;Ö\0QUOT;\"\0REG;®",
    "\0THORN;Þ\0Uacute;Ú\0Ucirc;Û\0Ugrave;Ù\0Uuml;Ü\0Yacute;Ý\0aacute;á\0acirc;â\0acute;´",
    "\0aelig;æ\0agrave;à\0amp;&\0aring;å\0atilde;ã\0auml;ä\0brvbar;¦\0ccedil;ç\0cedil;¸\0cent;¢",
    "\0copy;©\0curren;¤\0deg;°\0divide;÷\0eacute;é\0ecirc;ê\0egrave;è\0eth;ð\0euml;ë\0frac12;½",
    "\0frac14;¼\0frac34;¾\0gt;>\0iacute;í\0icirc;î\0iexcl;¡\0igrave;ì\0iquest;¿\0iuml;ï\0laquo;«",
    "\0lt;<\0macr;¯\0micro;µ\0middot;·\0nbsp;\u{a0}\0not;¬\0ntilde;ñ\0oacute;ó\0ocirc;ô\0ograve;ò",
    "\0ordf;ª\0ordm;º\0oslash;ø\0otilde;õ\0ouml;ö\0para;¶\0plusmn;±\0pound;£\0quot;\"\0raquo;»",
    "\0reg;®\0sect;§\0shy;\u{ad}\0sup1;¹\0sup2;²\0sup3;³\0szlig;ß\0thorn;þ\0times;×\0uacute;ú",
    "\0ucirc;û\0ugrave;ù\0uml;¨\0uuml;ü\0yacute;ý\0yen;¥\0yuml;ÿ",
);

/// The characters that numeric references to U+0080..=U+009F give
/// (Windows-1252; 0 keeps the code point).
#[rustfmt::skip]
const C1_REPLACEMENTS: [u16; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021,
    0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0,
    0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

/// The character of the numeric reference to `code` (the numeric character reference end
/// state of WHATWG HTML).
fn decode_numeric(code: u32) -> char {
    let code = match code {
        0x80..=0x9F => match C1_REPLACEMENTS[(code - 0x80) as usize] {
            0 => code,
            replacement => u32::from(replacement),
        },
        code => code,
    };
    match code {
        0 => char::REPLACEMENT_CHARACTER,
        code => char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER),
    }
}

/// The longest named reference without `;` at the start of `text`, as its length and
/// characters.
fn decode_legacy_prefix(text: &str) -> Option<(usize, &'static str)> {
    LEGACY_ENTITIES
        .split('\0')
        .skip(1)
        .filter_map(|record| record.split_once(';'))
        .filter(|(name, _)| text.starts_with(name))
        .max_by_key(|(name, _)| name.len())
        .map(|(name, value)| (name.len(), value))
}

/// Binary-search a sorted `\0<name>;<value>` entity table.
fn bisect_entities(table: &'static str, name: &str) -> Option<&'static str> {
    let bytes = table.as_bytes();
    let (mut low, mut high) = (0, bytes.len());
    while low < high {
        let middle = low + (high - low) / 2;
        let start = low + bytes.get(low..=middle)?.iter().rposition(|&b| b == 0)?;
        let name_end = start + 1 + bytes.get(start + 1..)?.iter().position(|&b| b == b';')?;
        let end = bytes
            .get(name_end..)?
            .iter()
            .position(|&b| b == 0)
            .map_or(bytes.len(), |offset| name_end + offset);
        match bytes.get(start + 1..name_end)?.cmp(name.as_bytes()) {
            std::cmp::Ordering::Equal => return table.get(name_end + 1..end),
            std::cmp::Ordering::Less => low = end,
            std::cmp::Ordering::Greater => high = start,
        }
    }
    None
}

/// Return the characters of the named reference `name` (without `&` and `;`).
#[cfg(not(target_family = "wasm"))]
fn decode(name: &str) -> Option<&'static str> {
    bisect_entities(ENTITIES, name)
}

#[cfg(not(target_family = "wasm"))]
fn decode_named(name: &str) -> Option<Cow<'static, str>> {
    decode(name).map(Cow::Borrowed)
}

/// Fast path on wasm covering common entities, all legacy entities, and the special
/// whitespace/semicolon entries (`NewLine`, `Tab`, `semi`) that avoid `<textarea>`
/// edge cases.
#[cfg_attr(not(target_family = "wasm"), allow(dead_code))]
fn decode_wasm_fast_path(name: &str) -> Option<&'static str> {
    match name {
        "NewLine" => Some("\n"),
        "Tab" => Some("\t"),
        "apos" => Some("'"),
        "hellip" => Some("\u{2026}"),
        "mdash" => Some("\u{2014}"),
        "ndash" => Some("\u{2013}"),
        "semi" => Some(";"),
        "trade" => Some("\u{2122}"),
        _ => bisect_entities(LEGACY_ENTITIES, name),
    }
}

/// Filter `<textarea>` DOM decode output so unknown names (`&unknown;`) and partial
/// legacy-prefix matches (`&copyfoo;` -> `"©foo;"`) return `None` and fall back to
/// `decode_legacy_prefix` with `in_attribute` rules intact.
#[cfg_attr(not(target_family = "wasm"), allow(dead_code))]
fn decode_dom_result_filter(raw: &str, decoded: String) -> Option<String> {
    if decoded.is_empty() || decoded == raw || decoded.ends_with(';') {
        None
    } else {
        Some(decoded)
    }
}

#[cfg(target_family = "wasm")]
fn decode_named(name: &str) -> Option<Cow<'static, str>> {
    if let Some(value) = decode_wasm_fast_path(name) {
        return Some(Cow::Borrowed(value));
    }
    decode_via_dom(name).map(Cow::Owned)
}

#[cfg(target_family = "wasm")]
fn decode_via_dom(name: &str) -> Option<String> {
    use std::cell::RefCell;
    use wasm_bindgen::JsCast;

    thread_local! {
        static DECODER: RefCell<Option<web_sys::HtmlTextAreaElement>> = const { RefCell::new(None) };
    }

    DECODER.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        if slot.is_none() {
            let document = web_sys::window()?.document()?;
            let element = document.create_element("textarea").ok()?;
            let textarea = element.dyn_into::<web_sys::HtmlTextAreaElement>().ok()?;
            *slot = Some(textarea);
        }
        let textarea = slot.as_ref()?;
        let mut raw = String::with_capacity(name.len() + 2);
        raw.push('&');
        raw.push_str(name);
        raw.push(';');
        textarea.set_inner_html(&raw);
        let decoded = textarea.value();
        textarea.set_inner_html("");
        decode_dom_result_filter(&raw, decoded)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_entities_are_sorted_unique_and_resolve_to_their_characters() {
        let records: Vec<(&str, &str)> = ENTITIES
            .split('\0')
            .skip(1)
            .map(|record| record.split_once(';').expect("record has a name"))
            .collect();
        assert_eq!(records.len(), 2125);
        assert!(records.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for &(name, value) in &records {
            assert!(!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric()));
            assert!(matches!(value.chars().count(), 1 | 2), "{name}");
            assert_eq!(decode(name), Some(value), "{name}");
        }
        assert_eq!(
            records.iter().map(|(name, _)| name.len()).max(),
            Some(MAX_NAME_LEN)
        );
        for missing in ["", "EACUTE", "AEli", "AEliga", "zzzz", "amp;"] {
            assert_eq!(decode(missing), None, "{missing}");
        }
    }

    #[test]
    fn text_and_attribute_states_match_character_reference_rules() {
        for (source, text, attr) in [
            ("&copy=2", "©=2", "&copy=2"),
            ("&notin text", "¬in text", "&notin text"),
            ("&not;in &notin;", "¬in ∉", "¬in ∉"),
            ("&copy &copyé", "© ©é", "© ©é"),
            (
                "&amp;notin; &unknown;",
                "&notin; &unknown;",
                "&notin; &unknown;",
            ),
            ("&#65 text &#x41G", "A text AG", "A text AG"),
            (
                "&# &#x &#X; &#xG &#+1;",
                "&# &#x &#X; &#xG &#+1;",
                "&# &#x &#X; &#xG &#+1;",
            ),
            (
                "&#9999999999999999999999! &#x110000;",
                "\u{FFFD}! \u{FFFD}",
                "\u{FFFD}! \u{FFFD}",
            ),
        ] {
            assert_eq!(decode_html_entities(source), text, "{source}");
            assert_eq!(decode_html_entities_attr(source), attr, "{source}");
        }
        let zeros = "0".repeat(1024);
        let source = format!("&#{zeros}233;clair &#x{zeros}E9;clair &#{zeros};");
        assert_eq!(decode_html_entities(&source), "éclair éclair \u{FFFD}");
        assert!(matches!(
            decode_html_entities("plain &unknown;"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn legacy_names_and_numeric_references_follow_whatwg_html() {
        let legacy: Vec<(&str, &str)> = LEGACY_ENTITIES
            .split('\0')
            .skip(1)
            .map(|record| record.split_once(';').expect("legacy record has a name"))
            .collect();
        assert_eq!(legacy.len(), 106);
        assert!(legacy.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for &(name, value) in &legacy {
            assert_eq!(decode(name), Some(value), "{name}");
        }
        for (text, expected) in [
            ("amp Jerry", Some((3, "&"))),
            ("copy=2", Some((4, "\u{a9}"))),
            ("sup2x", Some((4, "\u{b2}"))),
            ("notin", Some((3, "\u{ac}"))),
            ("check", None),
            ("", None),
        ] {
            assert_eq!(decode_legacy_prefix(text), expected, "{text}");
        }
        for (code, expected) in [
            (0x41, 'A'),
            (0x80, '\u{20AC}'),
            (0x81, '\u{81}'),
            (0x85, '\u{2026}'),
            (0x93, '\u{201C}'),
            (0x94, '\u{201D}'),
            (0x9F, '\u{178}'),
            (0xA0, '\u{a0}'),
            (0, char::REPLACEMENT_CHARACTER),
            (0xD800, char::REPLACEMENT_CHARACTER),
            (0x11_0000, char::REPLACEMENT_CHARACTER),
            (0x1F600, '\u{1F600}'),
        ] {
            assert_eq!(decode_numeric(code), expected, "{code:#x}");
        }
    }

    #[test]
    fn html5_values_include_symbols_and_two_code_point_references() {
        for (name, value) in [
            ("check", "\u{2713}"),
            ("checkmark", "\u{2713}"),
            ("cross", "\u{2717}"),
            ("star", "\u{2606}"),
            ("starf", "\u{2605}"),
            ("lang", "\u{27E8}"),
            ("rang", "\u{27E9}"),
            ("colon", ":"),
            ("semi", ";"),
            ("equals", "="),
            ("plus", "+"),
            ("ast", "*"),
            ("VerticalLine", "|"),
            ("Afr", "\u{1D504}"),
            ("NotEqualTilde", "\u{2242}\u{338}"),
            ("fjlig", "fj"),
            ("CounterClockwiseContourIntegral", "\u{2233}"),
        ] {
            assert_eq!(decode(name), Some(value), "{name}");
        }
    }

    #[test]
    fn pasted_html_table_cells_store_decoded_entities() {
        let slice = crate::clipboard::Slice::from_html(concat!(
            "<table><tr><td>&check; done</td><td>&lang;x&rang;</td></tr>",
            "<tr><td>Caf&eacute; &alpha; &euro;</td><td>a&NotEqualTilde;b</td></tr></table>",
        ))
        .expect("table slice");
        let table = &slice.content[0];
        assert_eq!(table.flavour, "affine:table");
        for (key, expected) in [
            ("row-0:col-0", "\u{2713} done"),
            ("row-0:col-1", "\u{27E8}x\u{27E9}"),
            ("row-1:col-0", "Café α €"),
            ("row-1:col-1", "a\u{2242}\u{338}b"),
        ] {
            let text = &table.props["cells"][key]["text"];
            assert_eq!(text["delta"][0]["insert"], expected, "{key}: {text}");
        }
    }

    #[test]
    fn wasm_fast_path_and_dom_filter_preserve_whatwg_rules() {
        for name in [
            "amp", "AMP", "lt", "LT", "gt", "GT", "quot", "QUOT", "apos", "nbsp", "semi",
            "NewLine", "Tab", "copy", "COPY", "reg", "REG", "trade", "mdash", "ndash", "hellip",
        ] {
            assert_eq!(decode_wasm_fast_path(name), decode(name), "{name}");
        }
        assert_eq!(decode_wasm_fast_path("check"), None);
        assert_eq!(decode_wasm_fast_path("unknown"), None);
        assert_eq!(decode_wasm_fast_path(""), None);

        // Verify the invariants that keep the `<textarea>` DOM filter sound:
        // only `semi` ends with `;`, only `NewLine` contains `\n`, none contain `\r`,
        // and only `Tab` contains `\t`. All of them stay in `decode_wasm_fast_path`.
        let records: Vec<(&str, &str)> = ENTITIES
            .split('\0')
            .skip(1)
            .map(|record| record.split_once(';').expect("record has a name"))
            .collect();
        for &(name, value) in &records {
            if value.ends_with(';') || value.contains(['\n', '\r', '\t']) {
                assert_eq!(
                    decode_wasm_fast_path(name),
                    Some(value),
                    "special entity {name} must be in wasm fast path"
                );
            }
        }

        for (raw, decoded, expected) in [
            ("&check;", "\u{2713}", Some("\u{2713}")),
            (
                "&NotEqualTilde;",
                "\u{2242}\u{338}",
                Some("\u{2242}\u{338}"),
            ),
            (
                "&CounterClockwiseContourIntegral;",
                "\u{2233}",
                Some("\u{2233}"),
            ),
            ("&unknown;", "&unknown;", None),
            ("&copyfoo;", "\u{a9}foo;", None),
            ("&notbar;", "\u{ac}bar;", None),
            ("&empty;", "", None),
        ] {
            assert_eq!(
                decode_dom_result_filter(raw, decoded.to_string()).as_deref(),
                expected,
                "{raw} -> {decoded}"
            );
        }

        let overlong = format!("&{};", "a".repeat(MAX_NAME_LEN + 1));
        let overlong_legacy = format!("&copy{};", "a".repeat(MAX_NAME_LEN));
        let overlong_legacy_text = format!("\u{a9}{};", "a".repeat(MAX_NAME_LEN));
        for (source, text, attr) in [
            ("&semi;&NewLine;&Tab;", ";\n\t", ";\n\t"),
            ("&copyfoo;", "\u{a9}foo;", "&copyfoo;"),
            ("&unknown;", "&unknown;", "&unknown;"),
            ("&;", "&;", "&;"),
            (overlong.as_str(), overlong.as_str(), overlong.as_str()),
            (
                overlong_legacy.as_str(),
                overlong_legacy_text.as_str(),
                overlong_legacy.as_str(),
            ),
        ] {
            assert_eq!(decode_html_entities(source), text, "{source}");
            assert_eq!(decode_html_entities_attr(source), attr, "{source}");
        }
    }
}
