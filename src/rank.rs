//! 查询拆分与本地排序。

use crate::everything::{Item, SORT_DATE_MODIFIED_DESC};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

pub const MAX_RESULTS: usize = 50;
/// “包含”查询的上限；返回条数少于它时，结果就是全部匹配。
pub const ALL_CAP: u32 = 200;
/// 查询最多 3 条，编号到此即结束。
pub const LAST_STAGE: usize = 3;

pub struct Query {
    pub text: String,
    pub sort: u32,
    pub max: u32,
}

/// 用户使用了 Everything 自己的语法（通配符、路径、ext: 等）。
fn is_raw(q: &str) -> bool {
    q.contains(['*', '?', '|', '<', '>', '"', '!', ':', '\\', '/'])
}

/// 把输入变成依次执行的几条查询：包含、软件、前缀。
/// 多数情况下第一条就覆盖了全部匹配；只有匹配太多时才需要后两条，
/// 避免软件和精确结果被最近修改的文件挤出上限。
pub fn plan(q: &str) -> Vec<Query> {
    const NOISE: &str = r#" !"\Windows\WinSxS\" !"\$Recycle.Bin\""#;
    let files = |text: String, max| Query { text, sort: SORT_DATE_MODIFIED_DESC, max };
    if is_raw(q) {
        return vec![files(q.to_string(), 100)];
    }
    let single = q.chars().count() == 1;
    let app_term = if single { format!("startwith:{q}") } else { q.to_string() };
    let mut plan = Vec::with_capacity(3);
    // 单个 ASCII 字符的“包含”几乎命中全盘，没有意义。
    if !(single && q.is_ascii()) {
        plan.push(files(format!("{q}{NOISE}"), ALL_CAP));
    }
    plan.extend([
        files(format!(r#"<ext:exe|<ext:lnk "\Start Menu\">> {app_term}{NOISE}"#), 300),
        files(format!(r#"startwith:"{q}"{NOISE}"#), 80),
    ]);
    plan
}

fn at_word_start(s: &str, term: &str) -> bool {
    s.match_indices(term)
        .any(|(i, _)| s[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

fn score(item: &Item, q: &str, terms: &[&str]) -> i32 {
    let name = item.name.to_lowercase();
    let ext = item.ext();
    let stem = match name.rfind('.') {
        Some(i) if !ext.is_empty() => &name[..i],
        _ => &name[..],
    };
    let mut s = if stem == q || name == q {
        1000
    } else if stem.starts_with(q) {
        700
    } else if terms.iter().all(|t| at_word_start(&name, t)) {
        500
    } else if terms.iter().all(|t| name.contains(t)) {
        300
    } else {
        100
    };
    s -= stem.chars().count().min(60) as i32;

    let dir = format!("{}\\", item.dir.to_lowercase());
    match ext.as_str() {
        "exe" => s += 250,
        "lnk" if dir.contains("\\start menu\\") => s += 300,
        _ if item.is_dir => s += 40,
        _ => {}
    }
    if matches!(ext.as_str(), "exe" | "lnk")
        && ["unins", "setup", "install", "crash", "卸载"].iter().any(|w| name.contains(w))
        && !["unins", "setup", "install", "crash", "卸载"].iter().any(|w| q.contains(w))
    {
        s -= 350;
    }
    const DEEP: &[&str] = &[
        "\\windows\\installer\\", "\\temp\\", "\\node_modules\\", "\\.git\\", "\\package cache\\",
        "\\softwaredistribution\\", "\\prefetch\\", "\\servicing\\", "\\target\\debug\\",
        "\\target\\release\\", "\\driverstore\\", "\\cache\\", "\\recent\\",
    ];
    if DEEP.iter().any(|p| dir.contains(p)) {
        s -= 450;
    } else if dir.contains("\\appdata\\") && !matches!(ext.as_str(), "exe" | "lnk") {
        s -= 150;
    } else if dir.contains("\\windowsapps\\") {
        s -= 300; // 商店应用的 exe 往往不能直接启动
    } else if dir.contains("\\syswow64\\") {
        s -= 60;
    }
    s
}

/// 使用记录里的项目是否匹配输入，规则与 `plan` 一致。
/// Everything 语法无法在本地判断，返回 false，只对它查到的结果排序。
pub fn matches(item: &Item, query: &str) -> bool {
    if is_raw(query) {
        return false;
    }
    let (name, q) = (item.name.to_lowercase(), query.to_lowercase());
    if q.is_ascii() && q.len() == 1 {
        return name.starts_with(&q);
    }
    q.split_whitespace().all(|t| name.contains(t))
}

/// 去重并排序：用过的在前（`history` 的顺序，最近的最先），其余按得分。
pub fn finish(items: Vec<Item>, query: &str, history: &[Item]) -> Vec<Item> {
    let used: HashMap<String, usize> =
        history.iter().enumerate().map(|(n, i)| (i.path().to_lowercase(), n)).collect();
    let q = query.to_lowercase();
    let terms: Vec<&str> = q.split_whitespace().collect();
    let mut seen = HashSet::new();
    let mut scored: Vec<_> = items
        .into_iter()
        .filter_map(|i| {
            let key = i.path().to_lowercase();
            let last_used = used.get(&key).copied().unwrap_or(usize::MAX);
            seen.insert(key).then(|| ((last_used, Reverse(score(&i, &q, &terms))), i))
        })
        .collect();
    // 稳定排序：同分保持 Everything 给出的顺序（最近修改优先）
    scored.sort_by_key(|(k, _)| *k);
    scored.into_iter().take(MAX_RESULTS).map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str) -> Item {
        let (dir, name) = path.rsplit_once('\\').unwrap();
        Item { name: name.into(), dir: dir.into(), is_dir: !name.contains('.') }
    }

    fn order(q: &str, paths: &[&str]) -> Vec<String> {
        finish(paths.iter().map(|p| item(p)).collect(), q, &[]).iter().map(Item::path).collect()
    }

    #[test]
    fn app_beats_file_and_uninstaller() {
        let r = order("code", &[r"D:\x\code.txt", r"D:\VS\unins-code.exe", r"D:\VS\Code.exe"]);
        assert_eq!(r[0], r"D:\VS\Code.exe");
        assert_eq!(r[2], r"D:\VS\unins-code.exe");
    }

    #[test]
    fn recently_used_first_and_paths_dedupe() {
        let r = finish(
            [r"D:\a\note.exe", r"D:\b\old note.txt", r"D:\A\Note.exe", r"D:\c\my note.txt"].map(item).into(),
            "note",
            &[r"D:\C\my note.txt", r"D:\x\unrelated.exe", r"D:\b\old note.txt"].map(item),
        );
        let names: Vec<_> = r.iter().map(|i| &i.name[..]).collect();
        assert_eq!(names, ["my note.txt", "old note.txt", "note.exe"]);
    }

    #[test]
    fn history_matching() {
        let i = item(r"D:\x\My Notes.txt");
        assert!(matches(&i, "NOTE my") && matches(&i, "m"));
        assert!(!matches(&i, "n") && !matches(&i, "note z") && !matches(&i, "*.txt"));
    }

    #[test]
    fn plans() {
        assert_eq!(plan("a").len(), 2);
        assert_eq!(plan("微").len(), 3);
        assert_eq!(plan("*.rs").len(), 1);
        assert_eq!(plan("*.rs")[0].text, "*.rs");
        // 只有“包含”查询能提前结束，其他查询的上限不得与它相同
        assert_eq!(plan("note")[0].max, ALL_CAP);
        for q in [&plan("a")[0], &plan("*.rs")[0], &plan("note")[1], &plan("note")[2]] {
            assert_ne!(q.max, ALL_CAP);
        }
        assert!(["a", "微", "note", "*.rs"].iter().all(|q| plan(q).len() <= LAST_STAGE));
    }
}
