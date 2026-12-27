//! 查询拆分与本地排序。

use crate::everything::{Item, SORT_DATE_MODIFIED_DESC, SORT_DATE_RUN_DESC, SORT_RUN_COUNT_DESC};
use std::collections::HashSet;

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

/// 最近使用：来自 Everything 的运行历史，最近的在前，不限条数。
pub fn recent() -> Query {
    Query { text: "runcount:>0".into(), sort: SORT_DATE_RUN_DESC, max: u32::MAX }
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
        Query {
            text: format!(r#"<ext:exe|<ext:lnk "\Start Menu\">> {app_term}{NOISE}"#),
            sort: SORT_RUN_COUNT_DESC,
            max: 300,
        },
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
    s += item.runs.min(20) as i32 * 25;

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

pub fn finish(items: Vec<Item>, query: &str) -> Vec<Item> {
    let q = query.to_lowercase();
    let terms: Vec<&str> = q.split_whitespace().collect();
    let mut seen = HashSet::new();
    let mut scored: Vec<(i32, Item)> = items
        .into_iter()
        .filter(|i| seen.insert(i.path().to_lowercase()))
        .map(|i| (score(&i, &q, &terms), i))
        .collect();
    // 稳定排序：同分保持 Everything 给出的顺序（最近修改优先）
    scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    scored.into_iter().take(MAX_RESULTS).map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, runs: u32) -> Item {
        let (dir, name) = path.rsplit_once('\\').unwrap();
        Item { name: name.into(), dir: dir.into(), is_dir: !name.contains('.'), runs }
    }

    fn order(q: &str, paths: &[&str]) -> Vec<String> {
        finish(paths.iter().map(|p| item(p, 0)).collect(), q).iter().map(Item::path).collect()
    }

    #[test]
    fn app_beats_file_and_uninstaller() {
        let r = order("code", &[r"D:\x\code.txt", r"D:\VS\unins-code.exe", r"D:\VS\Code.exe"]);
        assert_eq!(r[0], r"D:\VS\Code.exe");
        assert_eq!(r[2], r"D:\VS\unins-code.exe");
    }

    #[test]
    fn usage_promotes_and_paths_dedupe() {
        let r = finish(
            vec![item(r"D:\a\notes.exe", 0), item(r"D:\b\notes2.exe", 20), item(r"D:\A\Notes.exe", 0)],
            "note",
        );
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].name, "notes2.exe");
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
