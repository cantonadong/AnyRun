//! Everything 的 WM_COPYDATA IPC（QUERY2 协议），不依赖 Everything64.dll。

use crate::sys::wide;
use std::{mem::size_of, ptr::null};
use windows_sys::Win32::{
    Foundation::HWND, System::DataExchange::COPYDATASTRUCT, UI::WindowsAndMessaging::*,
};

const COPYDATA_QUERY2W: usize = 18;
const COPYDATA_INC_RUN_COUNTW: usize = 24;

const REQUEST_NAME: u32 = 0x1;
const REQUEST_PATH: u32 = 0x2;
const REQUEST_RUN_COUNT: u32 = 0x400;
const REQUEST: u32 = REQUEST_NAME | REQUEST_PATH | REQUEST_RUN_COUNT;

const ITEM_FOLDER: u32 = 0x1;
const ITEM_DRIVE: u32 = 0x2;

pub const SORT_DATE_MODIFIED_DESC: u32 = 14;
pub const SORT_RUN_COUNT_DESC: u32 = 20;
pub const SORT_DATE_RUN_DESC: u32 = 26;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub name: String,
    pub dir: String,
    pub is_dir: bool,
    pub runs: u32,
}

impl Item {
    pub fn path(&self) -> String {
        if self.dir.is_empty() {
            // “C:” 指该盘的当前目录，根目录必须带反斜杠
            if self.name.ends_with(':') { format!("{}\\", self.name) } else { self.name.clone() }
        } else if self.dir.ends_with('\\') {
            format!("{}{}", self.dir, self.name)
        } else {
            format!("{}\\{}", self.dir, self.name)
        }
    }

    /// 小写扩展名，不含点；文件夹为空。
    pub fn ext(&self) -> String {
        match self.name.rsplit_once('.') {
            Some((_, e)) if !self.is_dir => e.to_lowercase(),
            _ => String::new(),
        }
    }
}

fn window() -> HWND {
    ["EVERYTHING_TASKBAR_NOTIFICATION", "EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)"]
        .iter()
        .map(|c| unsafe { FindWindowW(wide(c).as_ptr(), null()) })
        .find(|h| !h.is_null())
        .unwrap_or(std::ptr::null_mut())
}

fn send(from: HWND, kind: usize, data: &[u8]) -> bool {
    let to = window();
    if to.is_null() {
        return false;
    }
    let cds = COPYDATASTRUCT {
        dwData: kind,
        cbData: data.len() as u32,
        lpData: data.as_ptr() as *mut _,
    };
    let mut result = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(
            to,
            WM_COPYDATA,
            from as usize,
            &cds as *const _ as isize,
            SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        )
    };
    sent != 0 && result != 0
}

/// 发起异步查询；结果稍后以 WM_COPYDATA(dwData = id) 送回 `reply`。
pub fn query(reply: HWND, id: u32, search: &str, sort: u32, max: u32) -> bool {
    let mut buf = Vec::with_capacity(28 + search.len() * 2 + 2);
    // reply_hwnd, reply_message, search_flags, offset, max_results, request_flags, sort
    for v in [reply as usize as u32, id, 0, 0, max, REQUEST, sort] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    for c in wide(search) {
        buf.extend_from_slice(&c.to_le_bytes());
    }
    send(reply, COPYDATA_QUERY2W, &buf)
}

/// 运行次数存放在 Everything 自己的历史里，用于排序，本程序不落任何数据库。
pub fn inc_run_count(path: &str) -> bool {
    let bytes: Vec<u8> = wide(path).iter().flat_map(|c| c.to_le_bytes()).collect();
    send(std::ptr::null_mut(), COPYDATA_INC_RUN_COUNTW, &bytes)
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn str_at(d: &[u8], at: &mut usize) -> Option<String> {
    let bytes = (u32_at(d, *at)? as usize).checked_mul(2)?;
    let start = *at + 4;
    let raw = d.get(start..start.checked_add(bytes)?)?;
    *at = start + bytes + 2; // 跳过结尾 NUL
    let units = raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    Some(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect())
}

/// 解析 EVERYTHING_IPC_LIST2；数据来自其他进程，所有偏移都做边界检查。
pub fn parse(d: &[u8]) -> Vec<Item> {
    const HEADER: usize = 5 * size_of::<u32>();
    if u32_at(d, 12) != Some(REQUEST) {
        return Vec::new();
    }
    let count = (u32_at(d, 4).unwrap_or(0) as usize).min(d.len() / 8);
    (0..count)
        .map_while(|i| {
            let flags = u32_at(d, HEADER + i * 8)?;
            let mut at = u32_at(d, HEADER + i * 8 + 4)? as usize;
            let name = str_at(d, &mut at)?;
            let dir = str_at(d, &mut at)?;
            let runs = u32_at(d, at)?;
            Some(Item { name, dir, is_dir: flags & (ITEM_FOLDER | ITEM_DRIVE) != 0, runs })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut d = Vec::new();
        for v in [1u32, 1, 0, REQUEST, 1, 0, 28] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        for s in ["微信.exe", "D:\\Apps"] {
            d.extend_from_slice(&(s.encode_utf16().count() as u32).to_le_bytes());
            wide(s).iter().for_each(|c| d.extend_from_slice(&c.to_le_bytes()));
        }
        d.extend_from_slice(&7u32.to_le_bytes());
        d
    }

    #[test]
    fn parses_list2() {
        let items = parse(&sample());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path(), "D:\\Apps\\微信.exe");
        assert_eq!((items[0].runs, items[0].is_dir), (7, false));
        assert_eq!(items[0].ext(), "exe");
    }

    #[test]
    fn drive_root_path() {
        let c = Item { name: "C:".into(), dir: String::new(), is_dir: true, runs: 0 };
        assert_eq!(c.path(), "C:\\");
    }

    #[test]
    fn truncated_reply_never_panics() {
        let d = sample();
        for n in 0..d.len() {
            assert!(parse(&d[..n]).is_empty());
        }
    }
}
