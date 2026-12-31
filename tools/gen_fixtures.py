#!/usr/bin/env python3
"""生成 `tests/fixtures/` 下的回归样例夹具。

- SVG / DXF / DOCX / XLSX：脚本生成的最小但结构真实的样例；
- G-code：从 `../tool/logs/wm-verify/` 复制已通过 CLI 验证的四固件输出（若存在）。

用法（在仓库根目录）：``python tools/gen_fixtures.py``
"""

from __future__ import annotations

import pathlib
import shutil
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "tests" / "fixtures"
VERIFY = ROOT.parent / "tool" / "logs" / "wm-verify"

SVG = """<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="60mm" viewBox="0 0 80 60">
  <g fill="none" stroke="#000000" stroke-width="0.4">
    <path d="M 5 5 L 35 5 L 35 25 Z"/>
    <rect x="45" y="5" width="25" height="20"/>
    <circle cx="20" cy="42" r="10"/>
    <path d="M 45 40 C 55 25, 65 55, 75 40"/>
  </g>
</svg>
"""

# R12 ASCII DXF：LINE、带凸度的闭合 LWPOLYLINE、CIRCLE、ARC、POLYLINE
DXF = """0
SECTION
2
HEADER
9
$ACADVER
1
AC1009
0
ENDSEC
0
SECTION
2
ENTITIES
0
LINE
8
0
10
0
20
0
11
60
21
0
0
LWPOLYLINE
8
0
90
4
70
1
10
10
20
10
10
40
20
10
42
0.5
10
30
20
30
10
10
20
20
0
CIRCLE
8
0
10
50
20
25
40
8
0
ARC
8
0
10
70
20
25
40
10
50
0
51
180
0
POLYLINE
8
0
66
1
70
0
0
VERTEX
8
0
10
85
20
10
0
VERTEX
8
0
10
95
20
10
0
VERTEX
8
0
10
90
20
20
0
SEQEND
0
ENDSEC
0
EOF
"""

DOCX_CONTENT_TYPES = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>
"""

ROOT_RELS = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>
"""

# 红字规则样例：红字段落（标题 + 诗句）、黑色正文、含 gridSpan / vMerge 的表格
DOCX_DOCUMENT = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
<w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>静夜思</w:t></w:r></w:p>
<w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>床前明月光</w:t></w:r></w:p>
<w:p><w:r><w:rPr><w:color w:val="000000"/></w:rPr><w:t>（黑色正文，不参与导入）</w:t></w:r></w:p>
<w:p><w:r><w:rPr><w:color w:val="C00000"/></w:rPr><w:t>深红不算红字</w:t></w:r></w:p>
<w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>疑是地上霜</w:t></w:r></w:p>
<w:tbl>
<w:tr>
<w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>春眠不觉晓</w:t></w:r></w:p></w:tc>
<w:tc><w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>处处闻啼鸟</w:t></w:r></w:p></w:tc>
</w:tr>
<w:tr>
<w:tc><w:tcPr><w:vMerge w:val="continue"/></w:tcPr><w:p/></w:tc>
<w:tc><w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>夜来风雨声</w:t></w:r></w:p></w:tc>
<w:tc><w:p><w:r><w:rPr><w:color w:val="000000"/></w:rPr><w:t>花落知多少</w:t></w:r></w:p></w:tc>
</w:tr>
</w:tbl>
</w:body>
</w:document>
"""

XLSX_WORKBOOK = """<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="抄写清单" sheetId="1" r:id="rId1"/></sheets></workbook>
"""

XLSX_RELS = """<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>
"""

XLSX_STYLES = """<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><color rgb="FF000000"/></font><font><color rgb="FFFF0000"/></font></fonts><cellXfs count="2"><xf fontId="0" numFmtId="0"/><xf fontId="1" numFmtId="0"/></cellXfs></styleSheet>
"""

XLSX_SHARED = """<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3"><si><t>静夜思</t></si><si><t>注释</t></si><si><t>床前明月光</t></si></sst>
"""

XLSX_SHEET = """<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s" s="1"><v>0</v></c><c r="B1" t="s" s="0"><v>1</v></c></row><row r="2"><c r="A2" s="1"><v>12.50</v></c></row><row r="3"><c r="A3" t="s" s="0"><v>1</v></c><c r="B3" t="s" s="1"><v>2</v></c></row></sheetData></worksheet>
"""


def write_zip(name: str, entries: list[tuple[str, str]]) -> None:
    path = OUT / name
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for entry_name, content in entries:
            # 固定时间戳，保证重复生成字节一致
            info = zipfile.ZipInfo(entry_name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            zf.writestr(info, content.encode("utf-8"))
    print(f"wrote {path.relative_to(ROOT)} ({path.stat().st_size} bytes)")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "sample.svg").write_text(SVG, encoding="utf-8", newline="\n")
    (OUT / "sample.dxf").write_text(DXF, encoding="utf-8", newline="\n")
    write_zip(
        "sample.docx",
        [
            ("[Content_Types].xml", DOCX_CONTENT_TYPES),
            ("_rels/.rels", ROOT_RELS),
            ("word/document.xml", DOCX_DOCUMENT),
        ],
    )
    write_zip(
        "sample.xlsx",
        [
            ("xl/workbook.xml", XLSX_WORKBOOK),
            ("xl/_rels/workbook.xml.rels", XLSX_RELS),
            ("xl/styles.xml", XLSX_STYLES),
            ("xl/sharedStrings.xml", XLSX_SHARED),
            ("xl/worksheets/sheet1.xml", XLSX_SHEET),
        ],
    )
    for name in ("job_grbl.gcode", "job_marlin.gcode", "job_kat.gcode", "job_ebb.gcode"):
        src = VERIFY / name
        if src.is_file():
            dst = OUT / name
            shutil.copyfile(src, dst)
            print(f"copied {dst.relative_to(ROOT)} ({dst.stat().st_size} bytes)")
        else:
            print(f"skip {name}: {src} 不存在")


if __name__ == "__main__":
    main()