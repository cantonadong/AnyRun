//! 使用记录：本程序自己保存，与 Everything 的运行历史无关。
//!
//! 纯文本，每行是“次数<Tab>完整路径”，最近选择的在前；文件夹以反斜杠结尾。

use crate::{everything::Item, sys::wide};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

const MAX: usize = 200;
const DRIVE_REMOTE: u32 = 4;

fn file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("AnyRun").join("history.txt"))
}

pub fn load() -> Vec<Item> {
    let entries = file().map(|f| load_from(&f)).unwrap_or_default();
    entries.into_iter().map(|(_, item)| item).collect()
}

pub fn is_empty() -> bool {
    file().and_then(|f| fs::metadata(f).ok()).is_none_or(|m| m.len() == 0)
}

pub fn clear() {
    if let Some(f) = file() {
        let _ = fs::remove_file(f);
    }
}

/// 把刚选择的项目记到最前面，次数加一。
pub fn add(path: &str) {
    if let Some(f) = file() {
        let _ = add_to(&f, path, Path::new(path).is_dir());
    }
}

fn load_from(file: &Path) -> Vec<(u32, Item)> {
    let text = fs::read_to_string(file).unwrap_or_default();
    text.lines().filter_map(parse).collect()
}

fn add_to(file: &Path, path: &str, is_dir: bool) -> io::Result<()> {
    let line = |n: u32, p: &str, dir| format!("{n}\t{}{}\n", p.trim_end_matches('\\'), if dir { "\\" } else { "" });
    let key = path.trim_end_matches('\\').to_lowercase();
    let (same, others): (Vec<_>, Vec<_>) =
        load_from(file).into_iter().partition(|(_, i)| i.path().trim_end_matches('\\').to_lowercase() == key);
    let count = same.first().map_or(0, |(n, _)| *n).saturating_add(1);
    let mut text = line(count, path, is_dir);
    for (n, i) in others.iter().take(MAX - 1) {
        text += &line(*n, &i.path(), i.is_dir);
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    // 先写临时文件再替换，中途出错不会损坏原有记录
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, file).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn parse(line: &str) -> Option<(u32, Item)> {
    let (count, line) = line.split_once('\t')?;
    let path = line.trim_end_matches('\\');
    let (dir, name) = path.rsplit_once('\\').unwrap_or(("", path));
    Some((count.parse().ok()?, Item { name: name.into(), dir: dir.into(), is_dir: line.ends_with('\\') }))
}

/// 已删除的项目不再显示。网络位置不检查，断网时检查会卡住界面。
pub fn exists(item: &Item) -> bool {
    let path = item.path();
    let remote = path.starts_with(r"\\")
        || path.get(..2).is_some_and(|d| unsafe { GetDriveTypeW(wide(&format!("{d}\\")).as_ptr()) } == DRIVE_REMOTE);
    remote || Path::new(&path).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_deduped_and_capped() {
        let dir = std::env::temp_dir().join(format!("anyrun-test-{}", std::process::id()));
        let f = dir.join("history.txt");
        for (p, d) in [(r"D:\a\微信.exe", false), (r"C:\", true), (r"D:\Dev", true), (r"d:\A\微信.EXE", false)] {
            add_to(&f, p, d).unwrap();
        }
        let got: Vec<_> = load_from(&f).iter().map(|(n, i)| (*n, i.path(), i.is_dir)).collect();
        let want = [(2, r"d:\A\微信.EXE", false), (1, r"D:\Dev", true), (1, r"C:\", true)];
        assert_eq!(got, want.map(|(n, p, d)| (n, p.to_string(), d)));

        for i in 0..MAX + 5 {
            add_to(&f, &format!(r"D:\{i}.txt"), false).unwrap();
        }
        let items = load_from(&f);
        assert_eq!(items.len(), MAX);
        assert_eq!(items[0].1.name, format!("{}.txt", MAX + 4));
        fs::remove_dir_all(dir).unwrap();
    }
}
