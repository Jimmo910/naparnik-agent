//! Recognises Russian text typed with the keyboard left in the English layout ("ghbdtn" for
//! "привет"), so that it is not taken for English. Local and without a dictionary: the message is
//! read as the keys pressed on ЙЦУКЕН (PC variant) and judged as a whole by three things:
//!
//! - its pairs of neighbouring letters: at least half are common in Russian, at most a quarter are
//!   common in English;
//! - its words: at most one in five cannot be Russian (no vowel, begins with ы, ь or ъ, a soft or a
//!   hard sign after a vowel) or is an everyday English word;
//! - its size: at least [`MIN_PAIRS`] pairs in two words. A message of one word has too few pairs to
//!   tell "jcnfyjdbcm" from an identifier, so it has to be one of [`SINGLE_WORDS`].
//!
//! In doubt the answer is "no": taking real English for Russian is the worse error. Not recognised:
//! a single word outside the list, some phrases of two short words ("xnj lfkmit"), Russian mixed
//! with as much code, paths or English (the instruction the program adds to a `/loop` task is
//! English as well). The other way round, a message of two rare command names or abbreviations can
//! still look Russian ("diff dnctl", "RFC 3339, UTC").

/// Fewer pairs of letters than this say nothing about the language.
const MIN_PAIRS: usize = 4;

/// The keys of the Russian letters; the shifted ones are brought here by [`base_key`].
const LETTER_KEYS: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
/// The keys of the Russian vowels: а е и о у ы э я ю ё.
const VOWEL_KEYS: &str = "ftbjes'z.`";
/// The keys of the letters no Russian word begins with: ы ь ъ.
const NEVER_FIRST_KEYS: &str = "sm]";
/// The keys of the soft and the hard sign.
const SIGN_KEYS: &str = "m]";
/// The keys of the one-letter words and particles: а и о у я в к с б ж.
const ONE_LETTER_WORDS: &str = "fbjezdrc,;";

/// What a message of one word usually is in a dialogue: привет, спасибо, пожалуйста, здравствуйте,
/// хорошо, почему, зачем, сделай, исправь, проверь, покажи, запусти, продолжай, продолжи, давай,
/// добавь, удали, напиши, объясни, посмотри, найди, открой, дальше, повтори, сделано, понятно,
/// отмена, стоп, готово, можно, нужно, хватит, верно, конечно, согласен, сколько, когда, нормально,
/// отлично.
const SINGLE_WORDS: &[&str] = &[
    "ghbdtn",
    "cgfcb,j",
    "gj;fkeqcnf",
    "plhfdcndeqnt",
    "[jhjij",
    "gjxtve",
    "pfxtv",
    "cltkfq",
    "bcghfdm",
    "ghjdthm",
    "gjrf;b",
    "pfgecnb",
    "ghjljk;fq",
    "ghjljk;b",
    "lfdfq",
    "lj,fdm",
    "elfkb",
    "yfgbib",
    "j,]zcyb",
    "gjcvjnhb",
    "yfqlb",
    "jnrhjq",
    "lfkmit",
    "gjdnjhb",
    "cltkfyj",
    "gjyznyj",
    "jnvtyf",
    "cnjg",
    "ujnjdj",
    "vj;yj",
    "ye;yj",
    "[dfnbn",
    "dthyj",
    "rjytxyj",
    "cjukfcty",
    "crjkmrj",
    "rjulf",
    "yjhvfkmyj",
    "jnkbxyj",
];

/// Everyday English words: none of them is a Russian word in the other layout.
const ENGLISH_WORDS: &[&str] = &[
    "a", "add", "and", "are", "async", "build", "by", "check", "ctrl", "file", "fix", "for", "get",
    "git", "height", "if", "in", "is", "it", "job", "key", "let", "new", "not", "object", "of",
    "on", "run", "show", "test", "that", "the", "then", "this", "to", "use", "vs", "why", "with",
    "yes", "you",
];

/// The common pairs of neighbouring letters of Russian, as the keys that type them: a first key and
/// the keys that follow it. Counted over Russian prose; pairs that are common in English too (the
/// next table) are left out, they tell nothing.
const RUSSIAN_PAIRS: &[(char, &str)] = &[
    ('q', "kc"),                       // й: лс
    ('w', "tfzb"),                     // ц: еаяи
    ('e', "qio[ghk;c."),               // у: йшщхпрлжсю
    ('r', "fhjcb"),                    // к: ароси
    ('t', "qrypdhkl;xcvn`"),           // е: йкнзврлджчсмтё
    ('y', "etysfjlzcbnm."),            // н: уеныаодяситью
    ('u', "fhjkb"),                    // г: ароли
    ('i', "fjb"),                      // ш: аои
    ('o', "b`"),                       // щ: иё
    ('p', "ydfhjzvm"),                 // з: нвароямь
    ('[', "edhjb"),                    // х: уврои
    (']', "tz"),                       // ъ: ея
    ('a', "j"),                        // ф: о
    ('s', "q[dvn"),                    // ы: йхвмт
    ('d', "rtysfhjkcn`"),              // в: кеныаролстё
    ('f', "qrtyupdghkl;zxcvn,.`"),     // а: йкенгзвпрлджячсмтбюё
    ('g', "etfhjb"),                   // п: уеарои
    ('h', "ertysdfj;zbm"),             // р: укенываожяиь
    ('j', "qrtyuiop[adghjkl;zxcvn,`"), // о: йкенгшщзхфвпролджячсмтбё
    ('k', "tfjzbm.`"),                 // л: еаояиьюё
    ('l', "tfhjkbm`"),                 // д: еаролиьё
    (';', "etyflb"),                   // ж: уенади
    ('\'', "rkn"),                     // э: клт
    ('z', "topdcn."),                  // я: ещзвстю
    ('x', "yfbn`"),                    // ч: наитё
    ('c', "rty]sfgjkzcbnm`"),          // с: кенъыаполяситьё
    ('v', "tsdfjzvb"),                 // м: еываоями
    ('b', "qwrtyip[dfhkzxcvbn,"),      // и: йцкеншзхварлячсмитб
    ('n', "rtfhjcbm.`"),               // т: кеаросиьюё
    ('m', "ry"),                       // ь: кн
    (',', "erto]shjk"),                // б: укещъырол
    ('.', "olxcn"),                    // ю: щдчст
    ('`', "yn"),                       // ё: нт
];

/// The common pairs of neighbouring letters of English, in the same form, without the pairs that are
/// among the most common ones of Russian.
const ENGLISH_PAIRS: &[(char, &str)] = &[
    ('q', "u"),
    ('w', "erioahn"),
    ('e', "wertypasdflxvnm"),
    ('r', "ertyuioaskvnm"),
    ('t', "etuioas"),
    ('u', "ertslnm"),
    ('i', "ertopsdgklcvnm"),
    ('o', "wrtuopsdfgjlxcvnm"),
    ('p', "ertuopal"),
    ('a', "rtyipsdfglcbnm"),
    ('s', "etuioashkc"),
    ('d', "eiob"),
    ('f', "io"),
    ('g', "ri"),
    ('h', "ioa"),
    ('j', "e"),
    ('k', "eis"),
    ('l', "eyioasdl"),
    ('x', "t"),
    ('c', "eoahl"),
    ('v', "eia"),
    ('b', "eoal"),
    ('n', "eioasdglv"),
    ('m', "eiopam"),
];

/// Whether `message` is Russian text typed in the English layout. The message itself is only read.
pub(super) fn is_russian_in_english_layout(message: &str) -> bool {
    if message.chars().any(|c| c.is_alphabetic() && !c.is_ascii()) {
        return false;
    }
    let keys = keys_without_code(message);
    let words: Vec<&str> = keys
        .split(|c| !is_letter_key(c))
        .filter(|word| has_latin_letter(word))
        .collect();
    if keys
        .split_whitespace()
        .filter(|w| has_latin_letter(w))
        .count()
        < 2
    {
        return matches!(words[..], [word] if SINGLE_WORDS.contains(&word.trim_end_matches([',', '.'])));
    }
    let foreign = words.iter().filter(|word| !may_be_russian(word)).count();
    foreign * 5 <= words.len() && pairs_look_russian(&keys)
}

/// The message as unshifted keys, with code between backticks replaced by a space. The backtick is
/// also the key of ё: it opens code only where no letter stands before it ("dc`" is "всё").
fn keys_without_code(message: &str) -> String {
    let mut keys = String::with_capacity(message.len());
    let mut in_code = false;
    let mut previous = ' ';
    for c in message.chars() {
        let key = base_key(c);
        if c == '`' && (in_code || previous == '`' || !is_letter_key(previous)) {
            in_code = !in_code;
            keys.push(' ');
        } else if !in_code {
            keys.push(key);
        }
        previous = key;
    }
    keys
}

/// The key of a character without Shift, for the keys that are letters in the Russian layout.
fn base_key(c: char) -> char {
    match c {
        '{' => '[',
        '}' => ']',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '~' => '`',
        _ => c.to_ascii_lowercase(),
    }
}

fn is_letter_key(c: char) -> bool {
    LETTER_KEYS.contains(c)
}

fn has_latin_letter(word: &str) -> bool {
    word.contains(|c: char| c.is_ascii_alphabetic())
}

/// Whether the keys of one word can make a Russian word; an everyday English word does not count.
fn may_be_russian(word: &str) -> bool {
    // Without the punctuation of an English sentence; the backtick is only ever ё here.
    let bare = word.trim_matches(|c| "[];',.".contains(c));
    if ENGLISH_WORDS.contains(&bare) || word.starts_with(|c| NEVER_FIRST_KEYS.contains(c)) {
        return false;
    }
    if word.len() == 1 {
        return ONE_LETTER_WORDS.contains(word);
    }
    let sign_after_vowel =
        pairs(word).any(|(a, b)| VOWEL_KEYS.contains(a) && SIGN_KEYS.contains(b));
    word.contains(|c| VOWEL_KEYS.contains(c)) && !sign_after_vowel
}

/// The first rule of the module: the shares of the pairs common in Russian and in English.
fn pairs_look_russian(keys: &str) -> bool {
    let (mut all, mut russian, mut english) = (0usize, 0usize, 0usize);
    for pair in pairs(keys).filter(|&(a, b)| is_letter_key(a) && is_letter_key(b)) {
        all += 1;
        russian += usize::from(is_common(RUSSIAN_PAIRS, pair));
        english += usize::from(is_common(ENGLISH_PAIRS, pair));
    }
    all >= MIN_PAIRS && russian * 2 >= all && english * 4 <= all
}

fn pairs(text: &str) -> impl Iterator<Item = (char, char)> {
    text.chars().zip(text.chars().skip(1))
}

fn is_common(table: &[(char, &str)], (first, second): (char, char)) -> bool {
    table
        .iter()
        .any(|&(key, followers)| key == first && followers.contains(second))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Russian phrases typed in the English layout, with what was meant.
    const RUSSIAN: &[(&str, &str)] = &[
        (
            "tot hfp gjdnjhztv 'rcgthtvtyn",
            "еще раз повторяем эксперемент",
        ),
        ("ghbdtn", "привет"),
        ("Ghbdtn!", "Привет!"),
        ("GHBDTN", "ПРИВЕТ"),
        ("gjxtve", "почему"),
        ("cgfcb,j", "спасибо"),
        ("gj;fkeqcnf", "пожалуйста"),
        ("[jhjij", "хорошо"),
        ("ghjdthm", "проверь"),
        ("j,]zcyb", "объясни"),
        ("rfr ltkf", "как дела"),
        ("to` hfp", "ещё раз"),
        ("dc` hf,jnftn", "всё работает"),
        ("dc` to` yt hf,jnftn", "всё ещё не работает"),
        ("gjxtve yt hf,jnftn&", "почему не работает?"),
        ("YT HF<JNFTN", "НЕ РАБОТАЕТ"),
        ("Bcghfdm jib,re", "Исправь ошибку"),
        ("pfgecnb ntcns", "запусти тесты"),
        ("yfqlb afqk", "найди файл"),
        ("xnj 'nj pyfxbn&", "что это значит?"),
        ("ult jib,rf", "где ошибка"),
        ("cltkfq rjvvbn", "сделай коммит"),
        ("lj,fdm ntcn", "добавь тест"),
        ("gjrf;b lbaa", "покажи дифф"),
        ("cj[hfyb b ghjdthm", "сохрани и проверь"),
        ("'nj yt nj", "это не то"),
        (
            "To` jlby djghjc^ ult yfcnhjqrb&",
            "Ещё один вопрос: где настройки?",
        ),
        ("{jhjij? ghjljk;fq", "Хорошо, продолжай"),
        ("J,]zcyb? rfr 'nj hf,jnftn", "Объясни, как это работает"),
        (">kz? ghjdthm jnx`n", "Юля, проверь отчёт"),
        ("\"ne aeyrwb. yflj elfkbnm", "Эту функцию надо удалить"),
        ("jxbcnb r'i b pfgecnb c,jhre", "очисти кэш и запусти сборку"),
        ("dthyb rfr ,skj", "верни как было"),
        ("gthtgbib aeyrwb./", "перепиши функцию."),
        (
            "yfgbib ghjwtlehe ghjdtltybz ljrevtynf",
            "напиши процедуру проведения документа",
        ),
        ("e,thb kbiytt", "убери лишнее"),
        ("z yt gjyzk", "я не понял"),
        ("d xtv ghbxbyf", "в чем причина"),
        ("rjulf ,eltn ujnjdj", "когда будет готово"),
        ("lf? cltkfq", "да, сделай"),
        ("ds,thb dnjhjq dfhbfyn", "выбери второй вариант"),
        ("gjl]tpl b c]`vrf j,]trnf", "подъезд и съёмка объекта"),
        (";`knsq wdtn ajyf", "жёлтый цвет фона"),
        (
            "jnrhjq vjlekm j,]trnf b yfqlb nfv ghjwtlehe pfgbcb",
            "открой модуль объекта и найди там процедуру записи",
        ),
        ("ye;yf j,hf,jnrf lkz 1C", "нужна обработка для 1С"),
    ];

    /// English phrases, commands, paths, names, code and abbreviations.
    const NOT_RUSSIAN: &[&str] = &[
        "fix the bug",
        "hello",
        "try again",
        "why?",
        "thanks",
        "continue",
        "go on",
        "don't do it",
        "it's fine, go on",
        "yes, please",
        "Fix the typo in the readme.",
        "WHY DOES IT FAIL",
        "check the key height",
        "by then the job is done",
        "git status",
        "ls -la",
        "cd src && ls",
        "npm run build",
        "npm ci",
        "cargo test --workspace",
        "kubectl get pods",
        "docker ps",
        "rg -n foo",
        "grep -rn \"x\" .",
        "ffmpeg -i in.mp4 out.gif",
        "jq '.[] ",
        " .id'",
        "sed 's/a/b/g' f.txt",
        "awk '{print $1}'",
        "py -m venv .venv",
        "gcc -lm x.c",
        "mv a b",
        "gh pr view",
        "src/main.rs",
        "./run.sh",
        "https://example.com/a/b?c=d",
        "C:\\Windows\\System32",
        "tsconfig.json",
        "nginx.conf",
        "ntdll.dll",
        "getUserById",
        "my_var_name",
        "HEIGHT",
        "style",
        "rhythm",
        "x = y + z;",
        "let x = foo(bar);",
        "if (a[i] < b[j]) { k++; }",
        "job: Job,",
        "height: 20,",
        "html css js",
        "grpc tls ssh",
        "sql ddl dml",
        "http tcp udp dns",
        "cfg xml xsd",
        "crc md5 sha",
        "gdb lldb",
        "ntfs vs hfs",
        "dbf ntx cdx",
        "hdd ssd nvme",
        "bgp ospf",
        "tcsh gh",
        "lgtm",
        "rtfm",
        "tl;dr",
        "xkcd",
        "qwerty",
        "asdf",
        "hjkl",
        "bcrypt",
        "fcntl",
        "pfctl",
        "522fccc56dcb",
        "`ghbdtn`",
        "see `rfr ltkf` in the log",
        "42",
        "",
    ];

    #[test]
    fn russian_in_the_english_layout_is_recognised() {
        for (typed, meant) in RUSSIAN {
            assert!(is_russian_in_english_layout(typed), "{typed:?} ({meant})");
        }
    }

    #[test]
    fn english_commands_names_and_code_are_not_russian() {
        for text in NOT_RUSSIAN {
            assert!(!is_russian_in_english_layout(text), "{text:?}");
        }
    }

    /// The price of preferring English in doubt: Russian the module does not see.
    #[test]
    fn known_misses() {
        for (typed, meant) in [
            ("rfr", "как"),
            ("jcnfyjdbcm", "остановись"),
            ("yt nj", "не то"),
            ("xnj lfkmit", "что дальше"),
            ("jnrhjq abks src/main.rs", "открой файлы src/main.rs"),
        ] {
            assert!(!is_russian_in_english_layout(typed), "{typed:?} ({meant})");
        }
    }

    /// Other letters than ASCII mean that the layout is not the English one.
    #[test]
    fn text_with_other_letters_is_left_alone() {
        for text in ["ghbdtn, мир", "ghbdtn rfr ltkf für", "привет, как дела"] {
            assert!(!is_russian_in_english_layout(text), "{text:?}");
        }
    }

    /// A backtick after a letter is ё, elsewhere it opens code, which is skipped.
    #[test]
    fn backtick_is_a_letter_or_code() {
        assert_eq!(keys_without_code("dc` to` hfp"), "dc` to` hfp");
        assert_eq!(keys_without_code("a `b c` d"), "a    d");
        assert_eq!(keys_without_code("```\nls\n```\nok"), "      \nok");
        assert!(is_russian_in_english_layout(
            "gjxtve gflftn `assert_eq!(left, right)`"
        ));
    }
}
