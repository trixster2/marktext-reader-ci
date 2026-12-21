//! 基础拼写检查（原版 Electron spellchecker 的对应物）：
//! 内置常用英文词表（约 1600 词根 + 词形变化规则）+ 系统词典
//! （/usr/share/dict/words 若存在）+ 用户自定义词典
//! （config_dir/custom-dictionary.txt，原版 addToDictionary 对应物）。
//! 中文/非 ASCII 词、URL、邮箱、含数字词、全大写缩略词不检查。
//! 建议词用编辑距离 ≤2 排序。仅 en-US 基础词典，界面如实标注。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

fn builtin() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| WORDS.split_whitespace().collect())
}

pub struct SpellChecker {
    custom: HashSet<String>,
    system: HashSet<String>,
}

impl SpellChecker {
    pub fn new(custom: HashSet<String>) -> Self {
        let system = ["/usr/share/dict/words", "/usr/share/dict/american-english"]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok())
            .map(|s| {
                s.lines()
                    .map(|w| w.trim().to_lowercase())
                    .filter(|w| !w.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Self { custom, system }
    }

    pub fn custom_words(&self) -> &HashSet<String> {
        &self.custom
    }
    pub fn add_custom(&mut self, word: &str) {
        self.custom.insert(word.to_lowercase());
    }

    fn known(&self, w: &str) -> bool {
        builtin().contains(w) || self.custom.contains(w) || self.system.contains(w)
    }

    /// 单词是否拼写正确（入参任意大小写）。
    pub fn is_correct(&self, word: &str) -> bool {
        if !should_check(word) {
            return true;
        }
        let w = word.to_lowercase();
        if self.known(&w) {
            return true;
        }
        // 所有格 / 缩略
        for suf in ["'s", "n't", "'re", "'ve", "'ll", "'d", "'m"] {
            if let Some(stem) = w.strip_suffix(suf) {
                if self.known(stem)
                    || matches!(
                        stem,
                        "don"
                            | "can"
                            | "won"
                            | "isn"
                            | "aren"
                            | "didn"
                            | "doesn"
                            | "haven"
                            | "hasn"
                            | "couldn"
                            | "wouldn"
                            | "shouldn"
                    )
                {
                    return true;
                }
            }
        }
        // 词形变化：复数/三单、过去式、进行时、副词、比较级
        let mut stems: Vec<String> = vec![];
        for suf in ["ies", "ied", "ier", "iest", "ily"] {
            if let Some(s) = w.strip_suffix(suf) {
                stems.push(format!("{s}y"));
            }
        }
        for suf in ["ing", "ed", "er", "est"] {
            if let Some(s) = w.strip_suffix(suf) {
                stems.push(s.to_string());
                stems.push(format!("{s}e"));
                // 双写末字母：running -> run
                let b = s.as_bytes();
                if b.len() >= 2 && b[b.len() - 1] == b[b.len() - 2] {
                    stems.push(s[..s.len() - 1].to_string());
                }
            }
        }
        for suf in ["es", "s", "ly", "ness", "ment", "ments", "ity", "ies"] {
            if let Some(s) = w.strip_suffix(suf) {
                stems.push(s.to_string());
            }
        }
        for pre in [
            "un", "re", "pre", "dis", "non", "over", "under", "out", "mis",
        ] {
            if let Some(s) = w.strip_prefix(pre) {
                stems.push(s.to_string());
            }
        }
        stems.iter().any(|s| s.len() >= 2 && self.known(s))
    }

    /// 文本中拼错的词（去重、按出现次数降序），返回 (词, 次数)。
    /// 跳过代码围栏、行内代码、链接目标、URL/邮箱。
    pub fn check_text(&self, text: &str) -> Vec<(String, usize)> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut in_fence = false;
        for line in text.lines() {
            let t = line.trim_start();
            if t.starts_with("```") || t.starts_with("~~~") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            for word in extract_words(&strip_code_and_links(line)) {
                if !self.is_correct(&word) {
                    *counts.entry(word).or_insert(0) += 1;
                }
            }
        }
        let mut out: Vec<_> = counts.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }

    /// 建议词：编辑距离 ≤2（词长 ≤4 时 ≤1），按距离、再按字母序，最多 5 个。
    pub fn suggestions(&self, word: &str) -> Vec<String> {
        let w = word.to_lowercase();
        let max_d = if w.len() <= 4 { 1 } else { 2 };
        let mut scored: Vec<(usize, String)> = builtin()
            .iter()
            .copied()
            .chain(self.custom.iter().map(|s| s.as_str()))
            .filter(|c| c.len().abs_diff(w.len()) <= max_d)
            .filter_map(|c| {
                let d = edit_distance(&w, c, max_d);
                (d <= max_d && d > 0).then(|| (d, c.to_string()))
            })
            .collect();
        scored.sort();
        scored.dedup_by(|a, b| a.1 == b.1);
        scored.into_iter().take(5).map(|(_, w)| w).collect()
    }
}

/// 是否值得检查：纯 ASCII 字母（含内部撇号）、长度 ≥3、非全大写缩略词。
pub fn should_check(word: &str) -> bool {
    word.len() >= 3
        && word.chars().all(|c| c.is_ascii_alphabetic() || c == '\'')
        && !word.chars().all(|c| !c.is_ascii_lowercase())
}

/// 从一行文本抽词（字母与内部撇号组成的串）。
pub fn extract_words(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for c in line.chars() {
        if c.is_ascii_alphabetic() || (c == '\'' && !cur.is_empty()) {
            cur.push(c);
        } else {
            if cur.len() >= 3 {
                out.push(cur.trim_matches('\'').to_string());
            }
            cur.clear();
        }
    }
    if cur.len() >= 3 {
        out.push(cur.trim_matches('\'').to_string());
    }
    out.into_iter().filter(|w| w.len() >= 3).collect()
}

/// 去掉行内代码 `...` 与链接目标 ](url)，保留链接文字。
fn strip_code_and_links(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    let mut in_code = false;
    while let Some(c) = chars.next() {
        match c {
            '`' => in_code = !in_code,
            ']' if chars.peek() == Some(&'(') => {
                out.push(c);
                chars.next();
                for c2 in chars.by_ref() {
                    if c2 == ')' {
                        break;
                    }
                }
            }
            _ if !in_code => out.push(c),
            _ => {}
        }
    }
    // URL/邮箱整段剔除
    out.split_whitespace()
        .filter(|tok| !tok.contains("://") && !tok.contains('@') && !tok.starts_with("www."))
        .collect::<Vec<_>>()
        .join(" ")
}

fn edit_distance(a: &str, b: &str, cap: usize) -> usize {
    // Levenshtein + 相邻转置（Damerau）：teh -> the 算 1
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev2: Vec<usize> = vec![];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        let mut row_min = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i >= 2 && j >= 2 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(prev2[j - 2] + 1);
            }
            row_min = row_min.min(v);
            cur.push(v);
        }
        if row_min > cap {
            return cap + 1;
        }
        prev2 = prev;
        prev = cur;
    }
    prev[b.len()]
}

/// 自定义词典读写（每行一词，小写）。
pub fn load_custom_dictionary() -> HashSet<String> {
    std::fs::read_to_string(crate::prefs::config_dir().join("custom-dictionary.txt"))
        .map(|s| {
            s.lines()
                .map(|w| w.trim().to_lowercase())
                .filter(|w| !w.is_empty())
                .collect()
        })
        .unwrap_or_default()
}
pub fn save_custom_dictionary(words: &HashSet<String>) {
    let dir = crate::prefs::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut list: Vec<_> = words.iter().collect();
    list.sort();
    let _ = std::fs::write(
        dir.join("custom-dictionary.txt"),
        list.iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

const WORDS: &str = "
a able about above across act action activity actually add address admit
adult affect after again against age agency agent ago agree agreement ahead
air algorithm all allow almost alone along already also although always american
among amount an analysis and animal another answer any anyone anything appear
apply approach are area argue arm around array arrive art article artist
as ask assume at attack attention attorney audience author available avoid away
baby back background bad bag ball bank bar base basic basis basket
battle be beach bear beat beautiful because become bed been before begin
behavior behind believe below benefit beside best bet better between beyond big
bill billion bit black block blog blood blow blue board body book
boolean born both bottle bottom box boy brain branch break bring brother
brown build building business busy but button buy by bye call came
camera campaign can cancer candidate capital captain car card care career carry
case catch cause cell center central century certain certainly chair challenge chance
change chapter character charge check child chinese choice choose church circle citizen
city civil claim class clear clearly click client close coach code cold
collection college color come comment commercial common community company compare computer concern
condition conference congress consider consist consumer contain content continue control cook cool
cost could count country county couple course court cover create crime cultural
culture cup current custom customer cut dark data database date daughter day
dead deal death debate decade decide decision deep default defense degree democrat
describe design despite detail determine develop development dictionary did die different difficult
dinner direction director discover discuss disease do doctor document does dog door
down download draft draw dream drive drop drug during each early earth
east easy eat economic economy edge editor education effect effort eight either
election else employee end energy english enjoy enough enter entire environment episode
equal equipment error especially essay essential establish even evening event every evidence
exactly example executive exist expect experience expert explain export eye face fact
factor fail fall false family far fast father fear federal feel feeling
fellow few field fight figure file fill film final finally financial find
fine finger finish fire firm first fish five floor fly focus folder
folk follow font food foot footnote for force foreign forget form format
former forward found four framework free friend from front full fun function
fund future game garden gas general generation get girl give glass go
goal good got government great green ground group grow growth guess gun
guy had hair half hand hang happen happy hard hardware has have
he head heading health hear heart heat heavy hello help her here
hero herself high him himself his history hit hold home hope hospital
hot hotel hour house how however huge human humor hundred husband i
idea identify if image imagine impact import important improve in include indeed
indicate individual industry information ingredient initial inside install instead institution instruction insurance
intellectual intend intense interaction interest interface internal international interview into investment involve
is issue it item its itself job join just keep key keyboard
kick kid kill kind kitchen knee know label labor lack land language
large last late later laugh law lawyer lay lead leader leaf league
learn least leave left leg legal less lesson let letter level liberal
library lie life light like likely limit line link list listen little
live local long look lose loss lot love low machine made main
major make man manage many markdown market marriage material matter may maybe
me mean measure media medical meet member memory men mention menu mere
merely mess message metal method middle might military milk mind mine minor
minute miss mission mode model modern module moment money month more morning
most mother motion mount mountain mouse mouth move movie much music must
my myself name nation national natural near nearly necessary neck need negative
negotiate neighbor neither nerve network never new news newspaper next nice night
no none nor north not note notes nothing notice notion novel now
nuclear number object occur of off offer office officer official often oh
oil ok okay old on once one only onto open operate opinion
opportunity option or order organization other others our out outside over own
owner package page pain paint pair panel paper paragraph parent part participant
particular partner party pass past patch path patient pattern pay peace peak
people pepper per perform perhaps period permanent permit person personal pet phase
phone photo phrase physical pick picture piece pile pilot pine pink pipe
pitch place plain plan plane planet plant plastic plate play please pleasure
plenty plot plus pocket poem poet poetry point pole police policy political
poll pollution pool poor popular population port pose position positive possess possibility
possible post pot potato potential pound pour poverty powder power practical practice
praise predict prefer preference premise preparation presence present president press pressure pretend
pretty prevent preview price pride priest primarily prime principal print prior prison
private probably problem procedure proceed process produce profession professor profile profit program
project promise proof proper property prospect protect proud prove provide psychology public
publish pull punishment purchase pure purpose push put quality quarter queen question
quick quickly quiet quit quite quote race radio rail rain raise range
rapid rare rate rather reach react read reader reading ready real reality
realize really reason receive recent recipe recognition recognize recommend record recover red
reduce reference reflect reform refuse region register regular reinforce reject relate relation
release relevant relief rely remain remember remove rent repair repeat replace reply
report represent republic request require research resemble reservation resident resist resolution resolve
resort resource respond response responsibility rest restaurant restore result retain retire return
reveal revenue review revolution reward rice rich rid ride rifle right ring
rise risk river road rock role roll romantic roof room root rope
rough round route row rub rule run rural sad safe said sail
salad salary sale salt same sample sanction sand satisfy sauce save saw
say scale scan scared scenario scene schedule scheme scholar school science scope
score scratch screen script scroll sea search season seat second secret section
sector secure see seed seek seem segment seize select self sell senator
send senior sense sensitive sentence separate sequence series serious serve server service
set setting settings settle seven several severe sex shade shake shall shame
shape share sharp she sheet shelf shell sheriff shift shine ship shirt
shock shoe shoot shop short shortcut shot should shoulder shout show shower
shut sick side sidebar sigh sight sign signal significance significant silence silent
silk silly silver similar simple simply sin since sing single sink sir
sister situation six size ski skill skin slave sleep slice slide slight
slim slip slope slow small smart smell smile smoke smooth snake snap
snow so soap soccer social society sock soft software soil solar soldier
solid solution solve some something son song soon sophisticated sorry sort soul
sound soup source south space spare speak special species specific speech speed
spell spend sphere spill spin spirit split spokesman sport spot spring square
squeeze stability stable staff stage stair stake stand star stare start state
statement station statistics status stay steady steal steel steep stem step stick
still stir stock stomach stone stop store storm story straight strange strategic
strategy stream street strength stress stretch strict strike string strip stroke strong
structure student studio study stuff style subject submit substance succeed such sudden
suffer sugar suggest suicide suit summer super supply support suppose supreme sure
surface surgery surprise surround survey survive suspect sustain swear sweep sweet swim
swing switch symbol symptom system tab table tactic tail take tale talent
talk tank tap tape target task taste tax tea teach teacher team
tear technical technique technology teen telephone telescope tell temperature temporary ten tend
tennis tension tent term terrible test text than thank thanks that the
theater their them theme then theory therapy there therefore these they thick
thin thing think third this those though thought thousand threat three throat
through throw thus ticket tie tight till time tin tiny tip tire
title to tobacco today toe together tomato tomorrow tone tongue tonight too
tool tooth top topic toss total touch tough tour toward tower town
toy trace track trade tradition traffic trail train transfer transform translate transport
travel treat treaty tree trend trial tribe trick trigger trip troop trouble
truck true truly trunk trust truth try tube tune tunnel turn tv
twelve twenty twice twin two type typewriter typical ugly ultimate unable uncle
under undergo uniform union unique unit united universe university unknown unless unlike
unlikely until up update upload upon upper urban urge us use used
useful user usual utility vacation valley valuable value van variable various vary
vast vegetable vehicle venture version versus very vessel veteran via victim victory
video view village violate violence violent virtually virus visible vision visit visual
vital voice volume volunteer vote voter vs vulnerable wage wait wake walk
wall wander want war warm warn warning was wash waste watch water
wave way we weak wealth weapon wear weather wedding week weekend weigh
welcome welfare well went were west wet what whatever wheel when where
whether which while whisper white who whole whom whose why wide wife
wild will win wind window wine wing winner winter wipe wire wisdom
wise wish with withdraw within without witness wolf woman wonder wood wooden
word work worker world worried worry worse worst worth would wound wrap
wrist write writing wrong yard yeah year yell yellow yes yesterday yet
yield you young your yours yourself youth zone zoom
inline online offline hello thanks welcome sorry please
";

#[cfg(test)]
mod tests {
    use super::*;
    fn checker() -> SpellChecker {
        SpellChecker::new(HashSet::new())
    }
    #[test]
    fn correct_and_misspelled() {
        let c = checker();
        assert!(c.is_correct("hello"));
        assert!(c.is_correct("Hello"));
        assert!(c.is_correct("markdown"));
        assert!(!c.is_correct("helo"));
        assert!(!c.is_correct("recieve"));
        assert!(!c.is_correct("seperate"));
    }
    #[test]
    fn morphology_and_contractions() {
        let c = checker();
        for w in [
            "running", "studies", "quickly", "bigger", "don't", "editor's", "themes",
        ] {
            assert!(c.is_correct(w), "{w}");
        }
    }
    #[test]
    fn skips_cjk_acronyms_and_code() {
        let c = checker();
        assert!(c.is_correct("拼豆"));
        assert!(c.is_correct("HTML"));
        let bad = c.check_text("# Title\n\nThis is a tset of teh editor.\n\n```\nlet helo = 1;\n```\n\nUse `recieve` inline and [link](https://exampel.com/helo).\n");
        let words: Vec<_> = bad.iter().map(|(w, _)| w.as_str()).collect();
        assert_eq!(words, vec!["teh", "tset"]); // 同次数按字母序
    }
    #[test]
    fn suggestions_ranked() {
        let c = checker();
        assert!(c.suggestions("helo").contains(&"hello".to_string()));
        assert!(c.suggestions("teh").contains(&"the".to_string()));
    }
    #[test]
    fn custom_dictionary() {
        let mut c = checker();
        assert!(!c.is_correct("beadformer"));
        c.add_custom("BeadFormer");
        assert!(c.is_correct("beadformer"));
    }
}
