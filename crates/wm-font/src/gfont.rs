//! `.gfont` 字库模型与读写。
//!
//! ## 字节布局（对照原 `fonts/v.java`、`fonts/a.java`、`com/kenjoy/cnc/encrypt/a_pkg/a.java`）
//!
//! ```text
//! [i32 BE] 版本 k（1..=5）
//! k >= 5: [i32 BE] 头部密文长度 n + [n 字节] TEA 密文（解出下方「头部」）
//! 头部:
//!   UTF  id           （写入方固定 "kvenjoy"）
//!   i32  字形种类 ordinal（0 中文2500 / 1 English / 2 中文3500 / 3 none / 4 中文6900）
//!   UTF  名称 b       （显示名，如「鬼」）
//!   UTF  作者 a
//!   UTF  描述 c
//!   i32  字高基准 d   （排版时 行高/d 为缩放系数）
//!   i32  字形总数 j
//!   k>=2: UTF 创建时间 n
//!   k>=4: UTF 更新时间 o
//! [i32 BE] 头部内联字形数 m（写出时取 min(30, j)，最大的若干字形）
//! m 个字形记录
//! j != 0 时：剩余字节是一个 zip 流，条目名为码位十进制字符串（k>=3）或单字符（k<3），
//!            条目内容为字形记录
//! ```
//!
//! 字形记录：`char(2B) + i32 浮点数个数 n + n×f32 BE + i32 指令数 m + m×u8`。
//! 指令 `0` = moveTo（新子路径起点），`1` = lineTo；浮点数数组是依次排列的 (x, y) 坐标。

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use wm_core::{Error, Point, Polyline, Result};
use wm_geometry::BBox;

/// 单个字形：轮廓（字库单位，基线原点）+ 由包围盒推出的前进宽度。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Glyph {
    /// 字形码位（Unicode 标量）。
    pub codepoint: char,
    /// 前进宽度（字库单位）：包围盒宽度 + 负左边界修正（与原 `entites.b.n()` 的 `d` 一致）。
    pub advance: f64,
    /// 轮廓折线；每条子路径以 moveTo 开始。
    pub outlines: Vec<Polyline>,
    /// 线段包围盒（字库单位）。
    pub bbox: Option<BBox>,
}

impl Glyph {
    /// 从原始「指令 + 扁平坐标数组」构造。
    pub fn from_raw(codepoint: char, floats: &[f32], cmds: &[u8]) -> Self {
        // 闭合判定只在子路径结束时做：终点回到起点才算闭合。
        // （中途经过起点不算——如「8」字形笔画会穿过起点但并未结束。）
        fn subpath_closed(pts: &[Point]) -> bool {
            pts.len() >= 3 && pts[0].distance(*pts.last().unwrap()) < 1e-6
        }
        let mut outlines: Vec<Polyline> = Vec::new();
        let mut current: Vec<Point> = Vec::new();
        for (idx, &cmd) in cmds.iter().enumerate() {
            let x = f64::from(*floats.get(idx * 2).unwrap_or(&0.0));
            let y = f64::from(*floats.get(idx * 2 + 1).unwrap_or(&0.0));
            let p = Point::new(x, y);
            match cmd {
                0 => {
                    if !current.is_empty() {
                        let closed = subpath_closed(&current);
                        outlines.push(Polyline {
                            points: std::mem::take(&mut current),
                            closed,
                        });
                    }
                    current.push(p);
                }
                _ => {
                    // 若第一条指令不是 moveTo，仍按新子路径起点处理，保证轮廓合法。
                    current.push(p);
                }
            }
        }
        if !current.is_empty() {
            let closed = subpath_closed(&current);
            outlines.push(Polyline {
                points: current,
                closed,
            });
        }
        let mut glyph = Self {
            codepoint,
            advance: 0.0,
            outlines,
            bbox: None,
        };
        glyph.recompute_metrics();
        glyph
    }

    fn recompute_metrics(&mut self) {
        let bbox = BBox::from_polylines(&self.outlines);
        self.bbox = bbox;
        self.advance = match bbox {
            Some(b) => {
                let width = b.max.x - b.min.x;
                width + b.min.x.max(0.0)
            }
            None => 0.0,
        };
    }

    /// 字形的宽、高（字库单位）。
    pub fn size(&self) -> (f64, f64) {
        match self.bbox {
            Some(b) => (b.max.x - b.min.x, b.max.y - b.min.y),
            None => (0.0, 0.0),
        }
    }
}

/// 字形种类（对应原 `fonts/q` 枚举的 ordinal）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlyphSetKind {
    Chinese2500,
    English,
    Chinese3500,
    None,
    Chinese6900,
    Other(i32),
}

impl GlyphSetKind {
    pub fn from_ordinal(value: i32) -> Self {
        match value {
            0 => Self::Chinese2500,
            1 => Self::English,
            2 => Self::Chinese3500,
            3 => Self::None,
            4 => Self::Chinese6900,
            other => Self::Other(other),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Chinese2500 => "中文2500字库".into(),
            Self::English => "English".into(),
            Self::Chinese3500 => "中文3500字库".into(),
            Self::None => "none".into(),
            Self::Chinese6900 => "中文6900字库".into(),
            Self::Other(v) => format!("未知({v})"),
        }
    }
}

/// 一个字库文件的内容。
#[derive(Debug, Clone, PartialEq)]
pub struct Gfont {
    /// 文件内记录的软件标识（`e`，通常为 `kvenjoy`）。
    pub name: String,
    /// 显示名（`b`，如「鬼」）。
    pub title: String,
    /// 作者（`a`）。
    pub author: String,
    /// 描述（`c`）。
    pub description: String,
    /// 字高基准（`d`，原排版中 `行高 / d * 字号%` 得到缩放系数）。
    pub font_size: i32,
    /// 声明字形数（`j`）。
    pub declared_count: i32,
    /// 创建时间（`n`，k>=2）。
    pub created: String,
    /// 更新时间（`o`，k>=4）。
    pub updated: String,
    /// 版本号（`k`）。
    pub version: i32,
    /// 字形种类。
    pub kind: GlyphSetKind,
    /// 字库文件路径（加载后填充）。
    pub path: Option<PathBuf>,
    /// 字形表。
    pub glyphs: Vec<Glyph>,
    index: BTreeMap<char, usize>,
}

impl Default for Gfont {
    fn default() -> Self {
        Self {
            name: String::new(),
            title: String::new(),
            author: String::new(),
            description: String::new(),
            font_size: 0,
            declared_count: 0,
            created: String::new(),
            updated: String::new(),
            version: 0,
            kind: GlyphSetKind::None,
            path: None,
            glyphs: Vec::new(),
            index: BTreeMap::new(),
        }
    }
}

impl Gfont {
    /// 由字形表直接构造字库（重建内部索引）。供测试、字库转换工具与内存字库使用。
    pub fn from_glyphs(
        name: impl Into<String>,
        title: impl Into<String>,
        font_size: i32,
        glyphs: Vec<Glyph>,
    ) -> Self {
        let mut font = Gfont {
            name: name.into(),
            title: title.into(),
            font_size,
            glyphs,
            ..Gfont::default()
        };
        font.declared_count = font.glyphs.len() as i32;
        font.version = 5;
        font.kind = GlyphSetKind::None;
        font.rebuild_index();
        font
    }

    fn rebuild_index(&mut self) {
        self.index.clear();
        for (i, g) in self.glyphs.iter().enumerate() {
            self.index.insert(g.codepoint, i);
        }
    }

    fn upsert(&mut self, glyph: Glyph) {
        if let Some(&i) = self.index.get(&glyph.codepoint) {
            self.glyphs[i] = glyph;
        } else {
            self.index.insert(glyph.codepoint, self.glyphs.len());
            self.glyphs.push(glyph);
        }
    }

    /// 是否包含某字符的字形。
    pub fn has_char(&self, c: char) -> bool {
        self.index.contains_key(&c)
    }

    /// 取字形。
    pub fn glyph(&self, c: char) -> Option<&Glyph> {
        self.glyph_index(c).map(|i| &self.glyphs[i])
    }

    /// 取字形在 `glyphs` 中的下标（内部 BTreeMap 索引，O(log n)）。
    ///
    /// 索引可能因外部直接修改 `glyphs` 而过期：校验下标与码位一致，
    /// 不一致时视为缺字，避免越界或取到错误字形。
    pub fn glyph_index(&self, c: char) -> Option<usize> {
        let i = *self.index.get(&c)?;
        match self.glyphs.get(i) {
            Some(g) if g.codepoint == c => Some(i),
            _ => None,
        }
    }

    /// 全部可用码位（升序）。
    pub fn codepoints(&self) -> Vec<char> {
        self.index.keys().copied().collect()
    }

    /// 字形数量。
    pub fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }

    /// 从字节解析 `.gfont`。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut cur = Cursor::new(bytes);
        let version = read_i32(&mut cur)?;
        if !(1..=5).contains(&version) {
            return Err(Error::UnsupportedFormat(format!(
                "gfont 版本 {version} 不受支持"
            )));
        }

        // 头部字段在 v5 时位于 TEA 密文里；v1..4 直接跟在版本号后。
        let decrypted: Vec<u8>;
        let header: &[u8] = if version >= 5 {
            let len = read_i32(&mut cur)?;
            if len < 0 || len as usize > bytes.len().saturating_sub(cur.position() as usize) {
                return Err(Error::InvalidData("gfont 加密头长度越界".into()));
            }
            let start = cur.position() as usize;
            let encrypted = &bytes[start..start + len as usize];
            decrypted = tea_decrypt(encrypted, &HEADER_KEY);
            cur.set_position((start + len as usize) as u64);
            &decrypted
        } else {
            let pos = cur.position() as usize;
            &bytes[pos..]
        };
        let plain_header_start = if version >= 5 { 0usize } else { 4usize };

        let mut hcur = Cursor::new(header);
        let name = read_utf(&mut hcur)?;
        let kind_ordinal = read_i32(&mut hcur)?;
        let title = read_utf(&mut hcur)?;
        let author = read_utf(&mut hcur)?;
        let description = read_utf(&mut hcur)?;
        let font_size = read_i32(&mut hcur)?;
        let declared_count = read_i32(&mut hcur)?;
        let created = if version >= 2 {
            read_utf(&mut hcur)?
        } else {
            String::new()
        };
        let updated = if version >= 4 {
            read_utf(&mut hcur)?
        } else {
            String::new()
        };
        if version < 5 {
            let consumed = hcur.position() as usize;
            cur.set_position((plain_header_start + consumed) as u64);
        }

        let mut font = Gfont {
            name,
            title,
            author,
            description,
            font_size,
            declared_count,
            created,
            updated,
            version,
            kind: GlyphSetKind::from_ordinal(kind_ordinal),
            ..Gfont::default()
        };

        let inline_count = read_i32(&mut cur)?;
        if inline_count < 0 {
            return Err(Error::InvalidData("gfont 内联字形数为负".into()));
        }
        for _ in 0..inline_count {
            let glyph = read_glyph_record(&mut cur)?;
            font.upsert(glyph);
        }

        let pos = cur.position() as usize;
        if declared_count != 0 && pos < bytes.len() {
            let tail = &bytes[pos..];
            // 剩余部分应为 zip（PK\x03\x04 本地文件头）。
            if tail.len() >= 4 && &tail[..4] == b"PK\x03\x04" {
                parse_zip_glyphs(tail, version, &mut font)?;
            }
        }
        font.rebuild_index();
        Ok(font)
    }

    /// 从文件加载 `.gfont`。
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        let mut font = Self::parse(&bytes)
            .map_err(|err| Error::InvalidData(format!("{}: {err}", path.display())))?;
        font.path = Some(path.to_path_buf());
        Ok(font)
    }
}

/// TEA 头部密钥（原 `fonts/v.java` 的静态数组 `p`）。
const HEADER_KEY: [u8; 16] = [1, 9, 8, 9, 0, 8, 2, 6, 1, 9, 9, 2, 0, 8, 2, 8];

/// 原 `com.kenjoy.cnc.encrypt.a_pkg.a.a(int[] data, int[] key)` 的逐行移植。
///
/// 算法是 Flash 版 TEA 的分组模式：16 轮 TEA 解密、8 字节块、带前缀扰码与尾部 padding 丢弃。
pub fn tea_decrypt(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    const DELTA: u32 = 2_654_435_769;
    const PREFIX: usize = 2;
    const SUFFIX: usize = 7;

    fn pack(v: &[u8]) -> Vec<u32> {
        let n = v.len();
        let mut out = vec![0u32; n / 4 + 1];
        let get = |i: usize| u32::from(*v.get(i).unwrap_or(&0));
        for i in (0..n).step_by(4) {
            out[i >> 2] = get(i + 3) | (get(i + 2) << 8) | (get(i + 1) << 16) | (get(i) << 24);
        }
        out
    }

    fn decrypt_block(v: &[u8], k: &[u32]) -> [u8; 8] {
        let w = pack(v);
        let mut v4 = w[0];
        let mut v5 = w[1];
        let mut sum: u32 = DELTA << 4;
        for _ in 0..16 {
            v5 = v5.wrapping_sub(
                ((v4 << 4).wrapping_add(k[2]))
                    ^ v4.wrapping_add(sum)
                    ^ ((v4 >> 5).wrapping_add(k[3])),
            );
            v4 = v4.wrapping_sub(
                ((v5 << 4).wrapping_add(k[0]))
                    ^ v5.wrapping_add(sum)
                    ^ ((v5 >> 5).wrapping_add(k[1])),
            );
            sum = sum.wrapping_sub(DELTA);
        }
        // 原实现：writeInt(bswap(v5)); writeInt(bswap(v4)) 等价于按小端序写出 v5、v4；
        // 读出 8 个无符号字节后再整体反转存入状态数组。
        let mut le = [0u8; 8];
        le[0..4].copy_from_slice(&v5.to_le_bytes());
        le[4..8].copy_from_slice(&v4.to_le_bytes());
        let mut e = [0u8; 8];
        for i in 0..8 {
            e[i] = le[7 - i];
        }
        e
    }

    let kp = pack(key);
    let k = [kp[0], kp[1], kp[2], kp[3]];

    let n = data.len();
    if n < 16 {
        return Vec::new();
    }
    let mut e = decrypt_block(&data[..16], &k);
    let marker = (e[0] & 7) as usize;
    // var8 = n - 1 - marker - PREFIX - SUFFIX
    let payload_len = n.saturating_sub(1 + marker + PREFIX + SUFFIX);

    let get8 = |buf: &[u8], off: usize| -> [u8; 8] {
        let mut b = [0u8; 8];
        for (i, item) in b.iter_mut().enumerate() {
            *item = *buf.get(off + i).unwrap_or(&0);
        }
        b
    };
    let mut out: Vec<u8> = Vec::with_capacity(payload_len);
    let mut prev: Vec<u8> = vec![0u8; 8]; // var3
    let mut offset = 8usize; // var7
    let mut idx = marker + 1; // var5

    // 前缀块
    let mut blocks = 0usize;
    while blocks < PREFIX {
        if idx < 8 {
            idx += 1;
            blocks += 1;
        } else {
            prev = get8(data, offset - 8).to_vec();
            let cur = get8(data, offset);
            for i in 0..8 {
                e[i] ^= cur[i];
            }
            e = decrypt_block(&e, &k);
            offset += 8;
            idx = 0;
        }
    }

    // 主体
    let mut remaining = payload_len;
    while remaining > 0 {
        if idx < 8 {
            out.push(e[idx] ^ *prev.get(idx).unwrap_or(&0));
            idx += 1;
            remaining -= 1;
        } else {
            prev = get8(data, offset - 8).to_vec();
            let cur = get8(data, offset);
            for i in 0..8 {
                e[i] ^= cur[i];
            }
            e = decrypt_block(&e, &k);
            offset += 8;
            idx = 0;
        }
    }

    // 尾部 padding 块
    let mut tail = 0usize;
    while tail < SUFFIX {
        if idx < 8 {
            idx += 1;
            tail += 1;
        } else {
            let cur = get8(data, offset);
            for i in 0..8 {
                e[i] ^= cur[i];
            }
            e = decrypt_block(&e, &k);
            offset += 8;
            idx = 0;
        }
    }
    out
}

fn read_i32(cur: &mut Cursor<&[u8]>) -> Result<i32> {
    let mut buf = [0u8; 4];
    read_exact(cur, &mut buf)?;
    Ok(i32::from_be_bytes(buf))
}

fn read_u16(cur: &mut Cursor<&[u8]>) -> Result<u16> {
    let mut buf = [0u8; 2];
    read_exact(cur, &mut buf)?;
    Ok(u16::from_be_bytes(buf))
}

fn read_exact(cur: &mut Cursor<&[u8]>, buf: &mut [u8]) -> Result<()> {
    use std::io::Read;
    cur.read_exact(buf)
        .map_err(|_| Error::InvalidData("gfont 数据被截断".into()))
}

/// `DataInputStream.readUTF`：2 字节长度 + modified UTF-8。
fn read_utf(cur: &mut Cursor<&[u8]>) -> Result<String> {
    let len = read_u16(cur)? as usize;
    let mut buf = vec![0u8; len];
    read_exact(cur, &mut buf)?;
    Ok(decode_modified_utf8(&buf))
}

/// 兼容 Java modified UTF-8（0xC0 0x80 表示 NUL，代理对按 CESU-8 拆分）。
fn decode_modified_utf8(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 & 0x80 == 0 {
            units.push(u16::from(b0));
            i += 1;
        } else if b0 & 0xE0 == 0xC0 && i + 1 < bytes.len() {
            let b1 = bytes[i + 1];
            units.push((u16::from(b0 & 0x1F) << 6) | u16::from(b1 & 0x3F));
            i += 2;
        } else if b0 & 0xF0 == 0xE0 && i + 2 < bytes.len() {
            let b1 = bytes[i + 1];
            let b2 = bytes[i + 2];
            units.push(
                (u16::from(b0 & 0x0F) << 12) | (u16::from(b1 & 0x3F) << 6) | u16::from(b2 & 0x3F),
            );
            i += 3;
        } else {
            i += 1;
        }
    }
    String::from_utf16_lossy(&units)
}

/// 读取一条字形记录（`fonts/a.java#a(DataInputStream,boolean)`）。
fn read_glyph_record(cur: &mut Cursor<&[u8]>) -> Result<Glyph> {
    let code = read_u16(cur)?;
    let codepoint = char::from_u32(u32::from(code)).unwrap_or('\u{FFFD}');
    let n = read_i32(cur)?;
    if n < 0 || n % 2 != 0 {
        return Err(Error::InvalidData(format!(
            "字形 0x{code:04X} 的坐标数非法: {n}"
        )));
    }
    // 声明的坐标数必须能被剩余字节容纳，避免按不可信长度预分配导致 OOM
    let remaining = cur.get_ref().len().saturating_sub(cur.position() as usize);
    if (n as usize) > remaining / 4 {
        return Err(Error::InvalidData(format!(
            "字形 0x{code:04X} 的坐标数超出剩余数据: {n}"
        )));
    }
    let n = n as usize;
    let mut floats = Vec::with_capacity(n);
    let mut buf = [0u8; 4];
    for _ in 0..n {
        read_exact(cur, &mut buf)?;
        floats.push(f32::from_be_bytes(buf));
    }
    let m = read_i32(cur)?;
    if m < 0 {
        return Err(Error::InvalidData(format!(
            "字形 0x{code:04X} 的指令数非法: {m}"
        )));
    }
    let remaining = cur.get_ref().len().saturating_sub(cur.position() as usize);
    if (m as usize) > remaining {
        return Err(Error::InvalidData(format!(
            "字形 0x{code:04X} 的指令数超出剩余数据: {m}"
        )));
    }
    let mut cmds = vec![0u8; m as usize];
    read_exact(cur, &mut cmds)?;
    Ok(Glyph::from_raw(codepoint, &floats, &cmds))
}

fn parse_zip_glyphs(zip_bytes: &[u8], version: i32, font: &mut Gfont) -> Result<()> {
    use std::io::Read;
    /// 单条字形记录的解压上限：正常字形远小于此值，防御 zip 炸弹式虚报尺寸。
    const MAX_ENTRY_BYTES: u64 = 8 * 1024 * 1024;
    let reader = Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|err| Error::InvalidData(format!("gfont zip 容器损坏: {err}")))?;
    let mut parsed: Vec<Glyph> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|err| Error::InvalidData(format!("gfont zip 条目损坏: {err}")))?;
        let name = entry.name().to_string();
        if entry.is_dir() || name.ends_with('/') {
            continue;
        }
        // 不按 entry.size()（不可信声明值）预分配；限流读取
        let mut data = Vec::new();
        entry
            .by_ref()
            .take(MAX_ENTRY_BYTES)
            .read_to_end(&mut data)
            .map_err(|err| Error::InvalidData(format!("gfont zip 条目读取失败: {err}")))?;
        if data.len() < 8 {
            continue;
        }
        let mut gcur = Cursor::new(data.as_slice());
        match read_glyph_record(&mut gcur) {
            Ok(glyph) => parsed.push(glyph),
            Err(_) => {
                // 记录损坏时按条目名兜底码位（k>=3 为十进制码位，k<3 为单字符）。
                let cp = if version < 3 {
                    name.chars().next().map(u32::from)
                } else {
                    name.trim().parse::<u32>().ok()
                };
                if let Some(cp) = cp {
                    if let Some(ch) = char::from_u32(cp) {
                        parsed.push(Glyph {
                            codepoint: ch,
                            ..Glyph::default()
                        });
                    }
                }
            }
        }
    }
    for glyph in parsed {
        font.upsert(glyph);
    }
    Ok(())
}

/// 字库目录的索引（对应原 `gcodeFonts/*.gfont` 扫描与字体管理）。
#[derive(Debug, Clone, Default)]
pub struct FontLibrary {
    pub fonts: Vec<Gfont>,
}

impl FontLibrary {
    /// 由已有字库构成。
    pub fn new(fonts: Vec<Gfont>) -> Self {
        Self { fonts }
    }

    pub fn len(&self) -> usize {
        self.fonts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty()
    }

    /// 按显示名（`title`）或文件名查找。
    pub fn find(&self, name: &str) -> Option<&Gfont> {
        self.fonts.iter().find(|f| {
            f.title == name
                || f.path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    == Some(name)
        })
    }

    /// 按文件路径匹配（原 `PageInfo.fontPath` 存的是字库文件名）。
    pub fn find_by_file_name(&self, file_name: &str) -> Option<&Gfont> {
        self.fonts.iter().find(|f| {
            f.path
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .is_some_and(|n| n == file_name || n == format!("{file_name}.gfont"))
        })
    }

    /// 扫描目录下全部 `.gfont`，按文件名排序返回；单个文件损坏会被跳过。
    pub fn scan_dir(dir: &Path) -> Result<Self> {
        let (lib, _errors) = Self::scan_dir_reporting(dir)?;
        Ok(lib)
    }

    /// 同 [`Self::scan_dir`]，同时返回无法解析的文件及原因。
    pub fn scan_dir_reporting(dir: &Path) -> Result<(Self, Vec<(PathBuf, String)>)> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("gfont"))
            {
                paths.push(path);
            }
        }
        paths.sort();
        let mut fonts = Vec::new();
        let mut errors = Vec::new();
        for path in paths {
            match Gfont::load(&path) {
                Ok(font) => fonts.push(font),
                Err(err) => errors.push((path, err.to_string())),
            }
        }
        Ok((Self { fonts }, errors))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_from_raw_builds_subpaths() {
        let floats = [
            0.0f32, 0.0, 10.0, 0.0, 10.0, 10.0, 0.0, 0.0, 20.0, 5.0, 30.0, 5.0,
        ];
        let cmds = [0u8, 1, 1, 1, 0, 1];
        let glyph = Glyph::from_raw('A', &floats, &cmds);
        assert_eq!(glyph.outlines.len(), 2);
        assert!(glyph.outlines[0].closed);
        assert_eq!(glyph.outlines[1].points.len(), 2);
        assert!((glyph.advance - 30.0).abs() < 1e-9);
        assert_eq!(glyph.bbox.unwrap().max.x, 30.0);
    }

    #[test]
    fn passing_through_start_midway_does_not_close_subpath() {
        // 「8」字形场景：笔画中途穿过起点但继续走，终点≠起点 → 不应判为闭合
        let floats = [0.0f32, 0.0, 10.0, 0.0, 0.0, 0.0, 10.0, 10.0];
        let cmds = [0u8, 1, 1, 1];
        let glyph = Glyph::from_raw('8', &floats, &cmds);
        assert_eq!(glyph.outlines.len(), 1);
        assert!(!glyph.outlines[0].closed, "中途经过起点不算闭合");
        // 真正回到起点收尾才算闭合
        let floats2 = [0.0f32, 0.0, 10.0, 0.0, 10.0, 10.0, 0.0, 0.0];
        let glyph2 = Glyph::from_raw('0', &floats2, &[0, 1, 1, 1]);
        assert!(glyph2.outlines[0].closed);
    }

    /// 测试字库目录：优先 `WM_TEST_FONT_DIR` 环境变量，其次仓库同级/原版运行时的 `gcodeFonts`。
    fn test_font_dir() -> Option<std::path::PathBuf> {
        if let Ok(dir) = std::env::var("WM_TEST_FONT_DIR") {
            let p = std::path::PathBuf::from(dir);
            if p.is_dir() {
                return Some(p);
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        for cand in ["gcodeFonts", "kuixian-engraving/runtime/gcodeFonts"] {
            let p = root.join(cand);
            if p.is_dir() {
                return Some(p);
            }
        }
        None
    }

    #[test]
    fn scan_font_dir_if_present() {
        let Some(dir) = test_font_dir() else {
            eprintln!("跳过字库扫描测试：未找到 gcodeFonts 目录（可用 WM_TEST_FONT_DIR 指定）");
            return;
        };
        let (lib, errors) = FontLibrary::scan_dir_reporting(&dir).unwrap();
        assert!(errors.is_empty(), "解析失败: {errors:?}");
        assert!(lib.len() >= 13);
        let ghost = lib.find("鬼").expect("应包含 鬼.gfont");
        assert_eq!(ghost.version, 5);
        assert_eq!(ghost.title, "鬼");
        assert_eq!(ghost.font_size, 600);
        assert!(
            ghost.glyph_count() >= 100,
            "glyph_count={}",
            ghost.glyph_count()
        );
        assert!(
            ghost.has_char('g') && ghost.has_char('一'),
            "鬼.gfont 应含 g / 一"
        );
        let g = ghost.glyph('g').unwrap();
        assert!(!g.outlines.is_empty(), "字形轮廓来自 zip 条目");
        assert!(g.advance > 0.0);
        let song = lib
            .find_by_file_name("宋_kvenjoy_宋培仁.gfont")
            .expect("应包含 宋 字库");
        assert!(song.has_char('中') && song.has_char('文'));
        assert!(!song.glyph('中').unwrap().outlines.is_empty());
    }
}
