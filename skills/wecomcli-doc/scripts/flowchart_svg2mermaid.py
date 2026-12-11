"""flowchart_svg2mermaid.py — 把流程图 SVG 还原成 mermaid。

SVG 是渲染产物，只有坐标、形状和文字，**没有拓扑语义**。本脚本把「谁指向谁」
重建出来，输出可直接交给 ``wecom doc import`` 的 mermaid 文本。

解析策略（关键）：单一、纯 Python、零第三方（仅标准库 ``xml.etree.ElementTree``
/ ``re`` / ``math``）。不假定某一家导出器的私有样式，按**三层置信度**判定，
高层拿不准就自动降到下一层::

    1. 语义层  元素自带 class / data-* 标注（mermaid 官方渲染器、部分 draw.io
               配置会输出 ``class="node"`` / ``class="edgePath"`` / ``nodeLabel``
               / ``edgeLabel``）—— 最可靠，直接采信。
    2. 结构层  兄弟顺序约定（draw.io / mxGraph 导出器把「形状 → 它的文本组」
               「边线 → 箭头 → 边标签」按固定顺序紧邻排列）。
    3. 几何层  包围盒包含 / 最近距离（万能兜底）。任何导出器都成立。

**刻意不依赖**的东西（这些随图变、随用户改样式变，拿来当判据必然翻车）：
具体的 ``stroke-width`` / ``fill`` 颜色值、是否 ``pointer-events``、
节点尺寸像素、只有直线没有曲线、节点一定是白底黑框。

Workflow::

    1. 容错读入 SVG（foreignObject 里的 HTML 常含 ``<br>`` / ``&nbsp;`` 这类
       非 well-formed XML，逐级降级重试，最差剥掉 foreignObject 用 <text> 回退）。
    2. 遍历全树、累积 transform 矩阵，收集形状 / 路径 / 文本 / 箭头装饰。
    3. 形状归类成节点（完整形状词表），文本按三层置信度归属到节点。
    4. 路径归类成边，端点用自适应容差匹配到节点；游离文本归给最近的边当标签。
    5. 检测容器（bbox 完全包住其它节点）输出 subgraph；判定整图方向。
    6. 输出 mermaid 到 stdout，自查报告到 stderr。

自查报告里 ``STATUS: OK`` 才可直接采信；``DEGRADED`` 表示有未识别形状、未匹配
的边或资源触顶，报告会逐条列出，需人工/模型补这几条，**不会静默丢弃**。

资源：文件大小硬限 2 MiB，元素数 / 文本长度 / path 点数触顶只记账并报
``DEGRADED``。不提供落盘参数，mermaid 只走 stdout。

Usage::

    python3 flowchart_svg2mermaid.py <in.svg> [--direction TD|LR]
"""

from __future__ import annotations

import argparse
import math
import os
import re
import sys
import xml.etree.ElementTree as ET

# 资源上限：SVG 是文本，真实流程图（63 节点 / 74 边的大图）约 40 KB，
# 下面的阈值留了 50 倍以上余量。防的是超大 / 超复杂输入把内存和 CPU 拖垮，
# 连带影响同机其他 skill——不是限制正常用图。
# MAX_ELEMENTS 必须卡得比"内存扛得住"更严：find_containers / match_endpoints 是
# O(n²) 的，节点数每翻一倍耗时翻四倍。实测 2 万元素要跑 27 秒，2000 元素 <1 秒。
# 真实最大用例（5 泳道 63 节点）是 174 个形状，2000 已留 10 倍余量。
MAX_SVG_BYTES = 2 * 1024 * 1024   # 文件大小硬上限(2 MiB)：还没解析，超了直接拒
MAX_ELEMENTS = 2000               # XML 元素数上限（同时压住 O(n²) 阶段的耗时）
MAX_TEXT_CHARS = 100000           # 文本总长上限
MAX_PATH_POINTS = 50000           # path 顶点总数上限


# ===========================================================================
# 容错读入
# ===========================================================================

# XML 只预定义 5 个实体，HTML 命名实体混进 foreignObject 会直接让解析失败
_ENTITIES = {
    "&nbsp;": "\u00a0", "&ndash;": "\u2013", "&mdash;": "\u2014",
    "&ldquo;": "\u201c", "&rdquo;": "\u201d", "&lsquo;": "\u2018",
    "&rsquo;": "\u2019", "&hellip;": "\u2026", "&middot;": "\u00b7",
    "&times;": "\u00d7", "&copy;": "\u00a9", "&reg;": "\u00ae",
    "&deg;": "\u00b0", "&euro;": "\u20ac", "&pound;": "\u00a3",
    "&bull;": "\u2022", "&laquo;": "\u00ab", "&raquo;": "\u00bb",
    "&larr;": "\u2190", "&rarr;": "\u2192", "&harr;": "\u2194",
}
_VOID = ("br", "img", "hr", "input", "col", "area", "base", "link", "meta", "source", "wbr")


def _sanitize(text):
    """把 HTML 味道的片段修成 well-formed XML。"""
    for k, v in _ENTITIES.items():
        text = text.replace(k, v)
    # 未转义的裸 & （不是实体开头）
    text = re.sub(r"&(?![a-zA-Z][a-zA-Z0-9]*;|#\d+;|#x[0-9a-fA-F]+;)", "&amp;", text)
    # void 元素补自闭合：<br> -> <br/>，已自闭合的不动
    for tag in _VOID:
        text = re.sub(r"<(%s)((?:\s[^<>]*?)?)(?<!/)>" % tag, r"<\1\2/>", text, flags=re.I)
    return text


def _errmsg(exc):
    """取 OSError 的可读原因，剔除其中的文件名/路径（避免暴露内部目录结构）。"""
    return getattr(exc, "strerror", None) or exc.__class__.__name__


def load_svg(path):
    """逐级降级读入，返回 (root, notes)。"""
    # OSError 的 str() 会把 filename 拼进去，只取 strerror，不回显路径；
    # ValueError 兜住路径含空字节等非法输入
    try:
        size = os.stat(path).st_size
    except (OSError, ValueError) as exc:
        raise SystemExit("无法读取 SVG：%s" % _errmsg(exc))
    if size > MAX_SVG_BYTES:
        raise SystemExit(
            "SVG 过大：%d 字节，超过上限 %d 字节（%d MiB）。"
            "流程图 SVG 通常只有几十 KB，这个体积不像流程图画布。"
            % (size, MAX_SVG_BYTES, MAX_SVG_BYTES // (1024 * 1024)))
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as fh:
            raw = fh.read()
    except OSError as exc:
        # 不能裸抛：traceback 会带上完整路径
        raise SystemExit("无法读取 SVG：%s" % _errmsg(exc))
    notes = []
    # 去掉 BOM / XML 声明前的垃圾
    start = raw.find("<svg")
    if start > 0:
        raw = raw[start:]
        notes.append("已剥掉 <svg> 之前的前置内容")
    # 导出器水印：<a href="...">Text is not SVG - cannot display</a> 之类，
    # 不是图的内容，无条件剥掉（否则会变成一个游离文本或假节点）
    raw, n = re.subn(r"<a\b[^>]*(?:diagrams\.net|draw\.io|mermaid)[^>]*>.*?</a>", "", raw, flags=re.S | re.I)
    if n:
        notes.append("已剥掉导出器水印链接 %d 处" % n)
    attempts = [
        ("原样", lambda t: t),
        ("清理 HTML 实体与 void 标签", _sanitize),
        # foreignObject 是 HTML 污染的唯一来源，剥掉后 <text> 回退仍在
        ("剥掉 foreignObject（用 <text> 回退）",
         lambda t: re.sub(r"<foreignObject\b.*?</foreignObject>", "", _sanitize(t), flags=re.S | re.I)),
        # 某些导出器尾部的 <switch> 兜底块带畸形属性
        ("剥掉 foreignObject + 尾部 switch 兜底块",
         lambda t: re.sub(r"<switch\b(?:(?!</switch>).)*?diagrams\.net.*?</switch>", "",
                          re.sub(r"<foreignObject\b.*?</foreignObject>", "", _sanitize(t), flags=re.S | re.I),
                          flags=re.S | re.I)),
    ]
    last = None
    for label, fn in attempts:
        try:
            root = ET.fromstring(fn(raw))
            if label != "原样":
                notes.append("XML 解析降级：%s" % label)
            return root, notes
        except ET.ParseError as exc:
            last = exc
    raise SystemExit("SVG 解析失败，四级降级均未成功：%s" % last)


def local(tag):
    return tag.rsplit("}", 1)[-1] if isinstance(tag, str) else ""


# SVG 的长度值允许带单位（px/pt/em/%…），不能直接 float()
_LEN = re.compile(r"^\s*(-?\d*\.?\d+(?:[eE][-+]?\d+)?)\s*(px|pt|pc|mm|cm|in|em|ex|rem|%)?\s*$")
_UNIT = {"px": 1.0, None: 1.0, "": 1.0, "pt": 4.0 / 3.0, "pc": 16.0,
         "mm": 96.0 / 25.4, "cm": 96.0 / 2.54, "in": 96.0,
         "em": 16.0, "ex": 8.0, "rem": 16.0}


def flt(value, default=0.0):
    """把 SVG 长度值转成用户单位；百分比 / 无法解析一律回退 default。"""
    if value is None:
        return default
    if isinstance(value, (int, float)):
        return float(value)
    m = _LEN.match(value)
    if not m:
        return default
    num, unit = float(m.group(1)), m.group(2)
    if unit == "%":
        return default
    return num * _UNIT.get(unit, 1.0)


# ===========================================================================
# transform 矩阵（不做这步，带缩放/平移分组的 SVG 坐标全错）
# ===========================================================================

IDENT = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)  # a b c d e f


def mat_mul(m, n):
    a1, b1, c1, d1, e1, f1 = m
    a2, b2, c2, d2, e2, f2 = n
    return (a1 * a2 + c1 * b2, b1 * a2 + d1 * b2,
            a1 * c2 + c1 * d2, b1 * c2 + d1 * d2,
            a1 * e2 + c1 * f2 + e1, b1 * e2 + d1 * f2 + f1)


def apply_mat(m, pt):
    a, b, c, d, e, f = m
    x, y = pt
    return (a * x + c * y + e, b * x + d * y + f)


def parse_transform(spec):
    """解析 transform 属性串，返回复合矩阵。"""
    m = IDENT
    if not spec:
        return m
    for name, args in re.findall(r"(\w+)\s*\(([^)]*)\)", spec):
        v = [float(x) for x in re.findall(r"-?\d*\.?\d+(?:[eE][-+]?\d+)?", args)]
        name = name.lower()
        if name == "translate" and v:
            m = mat_mul(m, (1, 0, 0, 1, v[0], v[1] if len(v) > 1 else 0))
        elif name == "scale" and v:
            m = mat_mul(m, (v[0], 0, 0, v[1] if len(v) > 1 else v[0], 0, 0))
        elif name == "matrix" and len(v) >= 6:
            m = mat_mul(m, tuple(v[:6]))
        elif name == "rotate" and v:
            r = math.radians(v[0])
            cos, sin = math.cos(r), math.sin(r)
            rot = (cos, sin, -sin, cos, 0, 0)
            if len(v) >= 3:  # 绕点旋转
                rot = mat_mul(mat_mul((1, 0, 0, 1, v[1], v[2]), rot), (1, 0, 0, 1, -v[1], -v[2]))
            m = mat_mul(m, rot)
        elif name in ("skewx", "skewy") and v:
            t = math.tan(math.radians(v[0]))
            m = mat_mul(m, (1, t, 0, 1, 0, 0) if name == "skewy" else (1, 0, t, 1, 0, 0))
    return m


# ===========================================================================
# path 数据解析（支持全部命令，不只 M/L/Z）
# ===========================================================================

_NUM = re.compile(r"-?\d*\.?\d+(?:[eE][-+]?\d+)?")
_CMD = re.compile(r"([MmLlHhVvCcSsQqTtAaZz])")
# 每个命令一组消费多少个参数
_ARITY = {"M": 2, "L": 2, "H": 1, "V": 1, "C": 6, "S": 4, "Q": 4, "T": 2, "A": 7, "Z": 0}


def parse_path(d):
    """返回 (顶点列表, 是否闭合)。曲线只取终点——重建拓扑不需要曲线中段。"""
    if not d:
        return [], False
    pts, closed = [], False
    cur = (0.0, 0.0)
    start = (0.0, 0.0)
    tokens = [t for t in _CMD.split(d) if t.strip()]
    i = 0
    while i < len(tokens):
        cmd = tokens[i]
        if cmd not in _ARITY and cmd.upper() not in _ARITY:
            i += 1
            continue
        up = cmd.upper()
        rel = cmd.islower()
        args = []
        if i + 1 < len(tokens) and not _CMD.fullmatch(tokens[i + 1] or ""):
            args = [float(x) for x in _NUM.findall(tokens[i + 1])]
        i += 2 if args else 1
        n = _ARITY[up]
        if n == 0:  # Z
            closed = True
            cur = start
            continue
        if not args:
            continue
        for k in range(0, len(args) - n + 1, n):
            chunk = args[k:k + n]
            if up == "H":
                cur = (cur[0] + chunk[0] if rel else chunk[0], cur[1])
            elif up == "V":
                cur = (cur[0], cur[1] + chunk[0] if rel else chunk[0])
            else:
                ex, ey = chunk[-2], chunk[-1]  # C/S/Q/T/A 的最后两个数就是终点
                cur = (cur[0] + ex, cur[1] + ey) if rel else (ex, ey)
            pts.append(cur)
            if up == "M" and k == 0:
                start = cur
    return pts, closed


def bbox_of(pts):
    xs = [p[0] for p in pts]
    ys = [p[1] for p in pts]
    return (min(xs), min(ys), max(xs), max(ys))


def poly_area(pts):
    """鞋带公式；用于把箭头装饰从节点里筛掉。"""
    n = len(pts)
    if n < 3:
        return 0.0
    s = sum(pts[i][0] * pts[(i + 1) % n][1] - pts[(i + 1) % n][0] * pts[i][1] for i in range(n))
    return abs(s) / 2.0


# ===========================================================================
# 遍历收集
# ===========================================================================

class Collected:
    def __init__(self):
        self.shapes = []    # dict(bbox, pts, kind, order, hint, rx, closed)
        self.curves = []    # dict(pts, order, dashed, m_start, m_end, hint)
        self.texts = []     # dict(x, y, content, order, hint, owner_order)
        self.decors = []    # dict(pts, bbox, order) 小闭合三角 = 箭头装饰
        self.unknown = []   # 未识别但看着像内容的元素
        self.overflow = []  # 触顶的资源项（元素数 / 文本长度 / path 点数）


def _style_dict(spec):
    """style="fill:none;stroke-width:2px" → {"fill": "none", "stroke-width": "2px"}"""
    out = {}
    if not spec:
        return out
    for item in spec.split(";"):
        if ":" in item:
            k, v = item.split(":", 1)
            out[k.strip().lower()] = v.strip()
    return out


def _class_hint(attrib):
    """语义层：读 class / data-* 里的角色标注。"""
    blob = " ".join(str(v) for k, v in attrib.items()
                    if k in ("class", "id") or k.startswith("data-")).lower()
    if not blob:
        return None
    if "edgelabel" in blob or "edge-label" in blob:
        return "edge_label"
    if "edgepath" in blob or "flowchart-link" in blob or "edge" in blob:
        return "edge"
    if "nodelabel" in blob or "node-label" in blob:
        return "node_label"
    if "cluster" in blob or "subgraph" in blob:
        return "cluster"
    if "node" in blob or "vertex" in blob:
        return "node"
    if "marker" in blob or "arrow" in blob:
        return "decor"
    return None


def _text_content(el):
    """取文本。<switch> 里 foreignObject 与 <text> 是同一内容的两份回退，
    只能取一份，否则文字会重复。优先 <text>（纯 SVG 坐标干净），
    没有才退 foreignObject 的 HTML。多行用 <br/> 连接。"""
    sw = el if local(el.tag).lower() == "switch" else el.find(".//{*}switch")
    scope = sw if sw is not None else el
    if local(scope.tag).lower() == "text":
        texts = [scope]          # el 自身就是 <text>，findall 找不到它自己
    else:
        texts = scope.findall("./{*}text") or scope.findall(".//{*}text")
    if texts:
        rows = []
        for t in texts:
            # tspan 各带 y 的情况，按 y 再 x 排
            spans = t.findall(".//{*}tspan")
            if spans:
                # tspan 的 y 相同 = 同一行（分段着色/分段定位），y 不同 = 换行
                grouped = {}
                for s in spans:
                    sy = flt(s.get("y"), flt(t.get("y")))
                    sx = flt(s.get("x"), flt(t.get("x")))
                    grouped.setdefault(round(sy, 1), []).append((sx, "".join(s.itertext())))
                for sy in sorted(grouped):
                    grouped[sy].sort(key=lambda r: r[0])
                    rows.append((sy, "".join(v for _, v in grouped[sy])))
            else:
                rows.append((flt(t.get("y")), "".join(t.itertext())))
        rows.sort(key=lambda r: r[0])
        parts = [r[1].strip() for r in rows if r[1].strip()]
        return "<br/>".join(parts)
    # foreignObject：块级元素边界当换行（el 本身就是 foreignObject 时直接用它）
    fo = scope if local(scope.tag).lower() == "foreignobject" else scope.find(".//{*}foreignObject")
    if fo is not None:
        parts, buf = [], []

        def walk(node):
            block = local(node.tag).lower() in ("div", "p", "li", "tr", "br")
            if local(node.tag).lower() == "br":
                if buf:
                    parts.append("".join(buf).strip())
                    buf.clear()
                return
            if node.text and node.text.strip():
                buf.append(node.text)
            for ch in list(node):
                walk(ch)
                if ch.tail and ch.tail.strip():
                    buf.append(ch.tail)
            if block and buf:
                parts.append("".join(buf).strip())
                buf.clear()

        walk(fo)
        if buf:
            parts.append("".join(buf).strip())
        return "<br/>".join(p for p in parts if p)
    return ""


def collect(root):
    """深度优先遍历，累积 CTM，按元素类型入桶。"""
    c = Collected()
    counter = [0]
    used = {"text": 0, "pts": 0}

    def capped(kind, limit, add=1):
        """资源计数。触顶只记账 + 停止继续收，不抛异常——脚本的既定哲学是
        「宁可 DEGRADED 也不静默丢弃」，报告里会把触顶项逐条列出。"""
        used[kind] += add
        if used[kind] > limit:
            msg = "%s 超过上限 %d（已达 %d）" % (kind, limit, used[kind])
            if msg not in c.overflow:
                c.overflow.append(msg)
            return True
        return False

    def visit(el, ctm, inherited_hint, owner_order):
        counter[0] += 1
        if counter[0] > MAX_ELEMENTS:
            msg = "XML 元素数超过上限 %d" % MAX_ELEMENTS
            if msg not in c.overflow:
                c.overflow.append(msg)
            return
        order = counter[0]
        tag = local(el.tag).lower()
        a = el.attrib
        ctm = mat_mul(ctm, parse_transform(a.get("transform")))
        hint = _class_hint(a) or inherited_hint

        if tag in ("defs", "style", "marker", "clippath", "mask", "symbol", "metadata", "title", "desc"):
            return  # 非绘制内容，整棵剪掉

        # ---- 文本 ----
        # text / switch（draw.io 的双回退）/ 裸 foreignObject（mermaid 官方渲染器）
        if tag in ("text", "switch", "foreignobject") or (tag == "g" and el.find("./{*}switch") is not None):
            content = _text_content(el)
            if content and capped("text", MAX_TEXT_CHARS, len(content)):
                return
            if content:
                # 定位点：优先 <text> 的 x/y（含 tspan 兜底），否则用 foreignObject 的中心
                probe = el if tag == "text" else el.find(".//{*}text")
                px = py = 0.0
                if probe is not None:
                    px, py = flt(probe.get("x")), flt(probe.get("y"))
                    if not (px or py):
                        sp = probe.find(".//{*}tspan")
                        if sp is not None:
                            px, py = flt(sp.get("x")), flt(sp.get("y"))
                if not (px or py):
                    # el 自身就是 foreignObject 时 find 找不到它自己
                    fo = el if tag == "foreignobject" else el.find(".//{*}foreignObject")
                    if fo is not None:
                        # width/height 常写成 "100%"，flt 回退 0，此时退化为用 x/y
                        px = flt(fo.get("x")) + flt(fo.get("width")) / 2
                        py = flt(fo.get("y")) + flt(fo.get("height")) / 2
                x, y = apply_mat(ctm, (px, py))
                c.texts.append({"x": x, "y": y, "content": content, "order": order,
                                "hint": hint, "owner_order": owner_order})
                return  # 文本子树不再往下走，避免重复收集

        # ---- 形状 / 路径 ----
        pts, closed, rx = [], False, 0.0
        if tag == "rect":
            x, y = flt(a.get("x")), flt(a.get("y"))
            w, h = flt(a.get("width")), flt(a.get("height"))
            if w > 0 and h > 0:
                pts = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
                closed = True
                rx = flt(a.get("rx"), flt(a.get("ry")))
        elif tag in ("ellipse", "circle"):
            cx, cy = flt(a.get("cx")), flt(a.get("cy"))
            if tag == "circle":
                rxx = ryy = flt(a.get("r"))
            else:
                rxx, ryy = flt(a.get("rx")), flt(a.get("ry"))
                rxx = rxx or ryy
                ryy = ryy or rxx
            if rxx > 0 and ryy > 0:
                pts = [(cx - rxx, cy - ryy), (cx + rxx, cy - ryy), (cx + rxx, cy + ryy), (cx - rxx, cy + ryy)]
                closed = True
                rx = min(rxx, ryy)
        elif tag in ("polygon", "polyline"):
            nums = [float(v) for v in _NUM.findall(a.get("points", ""))]
            pts = list(zip(nums[0::2], nums[1::2]))
            closed = tag == "polygon"
        elif tag == "line":
            pts = [(flt(a.get("x1")), flt(a.get("y1"))),
                   (flt(a.get("x2")), flt(a.get("y2")))]
        elif tag == "path":
            pts, closed = parse_path(a.get("d", ""))

        if pts and capped("pts", MAX_PATH_POINTS, len(pts)):
            pts = []
        if pts:
            pts = [apply_mat(ctm, p) for p in pts]
            sx = math.hypot(ctm[0], ctm[1]) or 1.0
            style = _style_dict(a.get("style"))
            klass = (a.get("class") or "").lower()

            def prop(name, fallback=""):
                """presentation attribute 优先，回退 style 里的同名声明。"""
                return (a.get(name) or style.get(name) or fallback).strip().lower()

            dash = prop("stroke-dasharray", "none")
            rec = {"pts": pts, "order": order, "hint": hint, "tag": tag,
                   "rx": rx * sx, "closed": closed, "bbox": bbox_of(pts),
                   # 虚线：draw.io 写 stroke-dasharray，mermaid 官方渲染器写在 class 里
                   "dashed": (dash not in ("", "none", "0")
                              or "dashed" in klass or "dotted" in klass),
                   "m_start": bool(a.get("marker-start") or style.get("marker-start")),
                   "m_end": bool(a.get("marker-end") or style.get("marker-end")),
                   "fill": prop("fill"),
                   "stroke": prop("stroke"),
                   "stroke_width": flt(prop("stroke-width", "1"), 1.0),
                   "area": poly_area(pts) if closed else 0.0}
            # 语义层优先
            if hint == "edge":
                c.curves.append(rec)
            elif hint == "decor":
                c.decors.append(rec)
            elif hint in ("node", "cluster"):
                c.shapes.append(rec)
            elif closed and rec["area"] > 0:
                c.shapes.append(rec)   # 稍后把箭头 / 文字底衬筛出去
            elif len(pts) >= 2:
                c.curves.append(rec)
            else:
                c.unknown.append(rec)

        for ch in list(el):
            visit(ch, ctm, hint, order if tag == "g" else owner_order)

    visit(root, IDENT, None, 0)
    return c


# ===========================================================================
# 形状 → mermaid 词表
# ===========================================================================

def classify(rec):
    """按几何特征定形状。刻意不看颜色和线宽——那些随用户改样式变。"""
    pts, bb = rec["pts"], rec["bbox"]
    w, h = bb[2] - bb[0], bb[3] - bb[1]
    if w <= 0 or h <= 0:
        return "rect"
    cx, cy = (bb[0] + bb[2]) / 2.0, (bb[1] + bb[3]) / 2.0
    tolx, toly = max(w * 0.12, 1.0), max(h * 0.12, 1.0)
    # 去掉闭合时重复的首点
    uniq = pts[:-1] if len(pts) > 2 and math.dist(pts[0], pts[-1]) < 1e-6 else pts
    n = len(uniq)

    if rec["tag"] in ("ellipse", "circle"):
        # 近正圆且填充比接近椭圆 → 双圆（mermaid 的 (( )) ）
        return "circle" if abs(w - h) <= max(w, h) * 0.15 else "round"
    if rec["tag"] == "rect":
        ratio = rec["rx"] / min(w, h) if min(w, h) else 0.0
        if ratio >= 0.45:          # 圆角半径≈半高 → 胶囊
            return "stadium"
        return "round" if ratio > 0.15 else "rect"

    if n == 4:
        onx = sum(1 for p in uniq if abs(p[0] - cx) <= tolx)
        ony = sum(1 for p in uniq if abs(p[1] - cy) <= toly)
        if onx >= 2 and ony >= 2:
            return "diamond"                      # 顶点在四边中点 → 菱形
        xs = sorted(p[0] for p in uniq)
        ys = sorted(p[1] for p in uniq)
        axis_aligned = (abs(xs[0] - xs[1]) <= tolx and abs(xs[2] - xs[3]) <= tolx
                        and abs(ys[0] - ys[1]) <= toly and abs(ys[2] - ys[3]) <= toly)
        if axis_aligned:
            return "rect"                         # 轴对齐矩形
        top = [p for p in uniq if p[1] < cy]
        bot = [p for p in uniq if p[1] >= cy]
        if len(top) == 2 and len(bot) == 2:
            wt = abs(top[0][0] - top[1][0])
            wbt = abs(bot[0][0] - bot[1][0])
            if abs(wt - wbt) <= max(wt, wbt) * 0.2:
                return "parallelogram"            # 上下等宽但错位
            return "trapezoid" if wt < wbt else "trapezoid_alt"
        return "rect"
    if n == 6:
        return "hexagon"
    if n == 5:
        return "rect"
    if n >= 8:
        # 顶点多且贴着包围盒 → 圆角矩形/胶囊（曲线被采样成多点）
        edge_hits = sum(1 for p in uniq
                        if abs(p[0] - bb[0]) <= tolx or abs(p[0] - bb[2]) <= tolx
                        or abs(p[1] - bb[1]) <= toly or abs(p[1] - bb[3]) <= toly)
        if edge_hits >= n * 0.6:
            return "stadium" if w > h * 2.2 else "round"
    return "rect"


WRAP = {
    "rect": "[{}]",
    "round": "({})",
    "stadium": "([{}])",
    "circle": "(({}))",
    "diamond": "{{{}}}",
    "hexagon": "{{{{{}}}}}",
    "parallelogram": "[/{}/]",
    "trapezoid": "[/{}\\]",
    "trapezoid_alt": "[\\{}/]",
    "cylinder": "[({})]",
}


# ===========================================================================
# 几何工具
# ===========================================================================

def dist_to_bbox(pt, bb):
    dx = max(bb[0] - pt[0], 0.0, pt[0] - bb[2])
    dy = max(bb[1] - pt[1], 0.0, pt[1] - bb[3])
    return math.hypot(dx, dy)


def inside(pt, bb, pad=0.0):
    return (bb[0] - pad <= pt[0] <= bb[2] + pad) and (bb[1] - pad <= pt[1] <= bb[3] + pad)


def dist_to_polyline(pt, pts):
    best = float("inf")
    for i in range(len(pts) - 1):
        (x1, y1), (x2, y2) = pts[i], pts[i + 1]
        dx, dy = x2 - x1, y2 - y1
        seg = dx * dx + dy * dy
        if seg <= 1e-9:
            best = min(best, math.dist(pt, (x1, y1)))
            continue
        t = max(0.0, min(1.0, ((pt[0] - x1) * dx + (pt[1] - y1) * dy) / seg))
        best = min(best, math.dist(pt, (x1 + t * dx, y1 + t * dy)))
    return best


def gen_ids(count):
    ids = []
    for i in range(count):
        s, n = "", i
        while True:
            s = chr(65 + n % 26) + s
            n = n // 26 - 1
            if n < 0:
                break
        ids.append("N" + s if len(s) > 1 else s)
    return ids


# ===========================================================================
# 重建：形状 → 节点
# ===========================================================================

# 流程图节点必须装得下至少一个字（约 16px 字号 + 内边距），箭头三角和文字
# 底衬都装不下。用**局部**判据（自身尺寸 + 有无描边），不用全图面积占比——
# 一旦图里有泳道容器，容器面积会把比例基准整体推高，正常节点会被误判成装饰。
MIN_NODE_SIDE = 24.0     # 短边下限：比一行字的行高还矮，不可能是节点
MIN_ARROW_DIAG = 34.0    # 箭头三角的包围盒对角线上限


def split_nodes_decors(c):
    """把闭合形状分成「节点」和「箭头 / 文字底衬」两堆；非闭合的并入边候选。"""
    closed = [s for s in c.shapes if s["closed"]]
    nodes, decors = [], list(c.decors)
    for s in closed:
        pts = s["pts"]
        uniq = pts[:-1] if len(pts) > 2 and math.dist(pts[0], pts[-1]) < 1e-6 else pts
        bb = s["bbox"]
        w, h = bb[2] - bb[0], bb[3] - bb[1]
        no_stroke = (not s["stroke"] or s["stroke"] == "none" or s["stroke_width"] <= 0)
        solid = s["fill"] and s["fill"] != "none" and (s["fill"] == s["stroke"] or not s["stroke"])
        if s["hint"] in ("node", "cluster"):
            nodes.append(s)                                   # 语义层已确认
        elif len(uniq) <= 4 and math.hypot(w, h) <= MIN_ARROW_DIAG and (solid or no_stroke):
            decors.append(s)                                  # 箭头三角
        elif no_stroke and min(w, h) < MIN_NODE_SIDE:
            decors.append(s)                                  # 文字底衬 / 分隔条
        elif min(w, h) < 6:
            decors.append(s)                                  # 退化成线的细条
        else:
            nodes.append(s)
    for s in c.shapes:
        if not s["closed"]:
            c.curves.append(s)
    for i, n in enumerate(nodes):
        n["idx"] = i
        n["kind"] = classify(n)
        n["label"] = ""
        n["children"] = []
    return nodes, decors, len(closed)


def find_containers(nodes):
    """容器 = bbox 完全包住别的节点（泳道 / 分组）。返回 (容器 id 集合, 子节点归属)。"""
    for a in nodes:
        for b in nodes:
            if a is b:
                continue
            if (a["bbox"][0] <= b["bbox"][0] and a["bbox"][1] <= b["bbox"][1]
                    and a["bbox"][2] >= b["bbox"][2] and a["bbox"][3] >= b["bbox"][3]
                    and (a["bbox"][2] - a["bbox"][0]) * (a["bbox"][3] - a["bbox"][1])
                    > (b["bbox"][2] - b["bbox"][0]) * (b["bbox"][3] - b["bbox"][1]) * 1.3):
                a["children"].append(b["idx"])
    containers = {n["idx"] for n in nodes if n["children"] or n["hint"] == "cluster"}
    contained = {}
    for n in nodes:
        if n["idx"] in containers:
            for ch in n["children"]:
                prev = contained.get(ch)          # 归给最小的那个容器
                if prev is None or len(nodes[prev]["children"]) > len(n["children"]):
                    contained[ch] = n["idx"]
    return containers, contained


# 容器（泳道 / 分组）的标题只写在**顶部标题带**里。带外的文本落进容器 bbox
# 纯属「被圈住」——边标签、图注都会落进来。若照单收下会被当成容器标题吞掉，
# 边标签再也到不了 attach_edge_labels，而报告依旧是 OK（静默出错，最危险）。
_TITLE_BAND_MIN = 20.0
_TITLE_BAND_MAX = 60.0


def _container_takes(t, node):
    """这条文本能不能当该容器的标题。"""
    if node["label"]:
        return False                      # 标题只有一条，第二条必是别的东西
    bb = node["bbox"]
    band = min(max((bb[3] - bb[1]) * 0.15, _TITLE_BAND_MIN), _TITLE_BAND_MAX)
    return t["y"] <= bb[1] + band


def assign_texts(c, nodes, containers):
    """文本归属：语义 → 结构顺序 → 几何。返回归不掉的游离文本。"""
    free_texts = []
    order_map = {}
    for n in nodes:
        order_map.setdefault(n["order"], n)

    def usable(t, n):
        """容器只收标题带内的文本，其余一律让它继续往下找 / 退回边标签。"""
        return n is not None and (n["idx"] not in containers or _container_takes(t, n))

    for t in c.texts:
        if t["hint"] == "edge_label":
            free_texts.append(t)
            continue
        target = None
        # 结构层：同一个 <g> 分组下、或紧随某个形状之后
        if t["owner_order"] and t["owner_order"] in order_map:
            cand = order_map[t["owner_order"]]
            if usable(t, cand):
                target = cand
        if target is None:
            prev = [n for n in nodes if n["order"] < t["order"]]
            if prev:
                cand = max(prev, key=lambda n: n["order"])
                # 只有确实落在它范围内才认（顺序约定可能被打破）
                if inside((t["x"], t["y"]), cand["bbox"], pad=4.0) and usable(t, cand):
                    target = cand
        # 几何层：落在谁的 bbox 内（容器让位给它的子节点）
        if target is None:
            hits = [n for n in nodes
                    if inside((t["x"], t["y"]), n["bbox"], pad=2.0) and usable(t, n)]
            if hits:
                target = min(hits, key=lambda n: (n["bbox"][2] - n["bbox"][0]) * (n["bbox"][3] - n["bbox"][1]))
        if target is None and t["hint"] == "node_label" and nodes:
            near = min(nodes, key=lambda n: dist_to_bbox((t["x"], t["y"]), n["bbox"]))
            if dist_to_bbox((t["x"], t["y"]), near["bbox"]) < 12 and usable(t, near):
                target = near
        if target is None:
            free_texts.append(t)
        else:
            target["label"] = (target["label"] + "<br/>" + t["content"]).strip("<br/>") \
                if target["label"] else t["content"]
    return free_texts


def build_edges(c, decors):
    """收集边，并用箭头装饰校正真实端点与箭头方向。"""
    edges = []
    for p in c.curves:
        pts = p["pts"]
        if len(pts) < 2:
            continue
        if math.dist(pts[0], pts[-1]) < 2.0 and len(pts) < 4:
            continue                                        # 退化
        edges.append({"pts": list(pts), "dashed": p["dashed"], "order": p["order"],
                      "m_start": p["m_start"], "m_end": p["m_end"], "label": ""})
    for d in decors:                                        # 每个箭头认领最近的边端点
        if not edges or len(d["pts"]) < 3:
            continue
        cxy = (sum(p[0] for p in d["pts"]) / len(d["pts"]),
               sum(p[1] for p in d["pts"]) / len(d["pts"]))
        best, bd, at_end = None, float("inf"), True
        for e in edges:
            for is_end, pt in ((False, e["pts"][0]), (True, e["pts"][-1])):
                dd = math.dist(cxy, pt)
                if dd < bd:
                    best, bd, at_end = e, dd, is_end
        if best is None or bd > 30:
            continue
        anchor = best["pts"][-1] if at_end else best["pts"][0]
        tip = max(d["pts"], key=lambda p: math.dist(p, anchor))   # 三角尖端
        if at_end:
            best["pts"][-1] = tip
            best["m_end"] = True
        else:
            best["pts"][0] = tip
            best["m_start"] = True
    return edges


def match_endpoints(edges, nodes, containers, tol):
    """端点 → 节点。返回 (成功, 宽松匹配, 未匹配)。"""

    def hit(pt, limit):
        """容器必须**单独兜底**——容器包着一堆节点，边端点几乎必然落在它内部、
        距离恒为 0，若与普通节点同池竞争会把所有边都吸到容器上。"""
        plain = [n for n in nodes if n["idx"] not in containers]
        boxes = [n for n in nodes if n["idx"] in containers]
        best = float("inf")
        for pool in (plain, boxes):
            if not pool:
                continue
            d, n = min(((dist_to_bbox(pt, x["bbox"]), x) for x in pool), key=lambda r: r[0])
            best = min(best, d)
            if d <= limit:
                return n, d
        return None, best

    resolved, loose, broken = [], [], []
    for e in edges:
        s, ds = hit(e["pts"][0], tol)
        t, dt = hit(e["pts"][-1], tol)
        if s is None or t is None:                  # 宽松重试一次，并记账
            s2, _ = hit(e["pts"][0], tol * 3)
            t2, _ = hit(e["pts"][-1], tol * 3)
            if s2 is not None and t2 is not None and s2 is not t2:
                e["src"], e["dst"] = s2, t2
                loose.append((e, round(ds, 1), round(dt, 1)))
                resolved.append(e)
            else:
                broken.append((e, round(ds, 1), round(dt, 1)))
            continue
        if s is t:
            # 两端落在同一节点：可能是真自环（路径绕出节点再回来，mermaid 写
            # A --> A），也可能是两个挨得很近的节点把一条短边吸到了一起。
            # 判据：路径是否明显伸到节点外面。
            if max(dist_to_bbox(p, s["bbox"]) for p in e["pts"]) > tol:
                e["src"], e["dst"] = s, t
                resolved.append(e)
            else:
                broken.append((e, round(ds, 1), round(dt, 1)))
            continue
        e["src"], e["dst"] = s, t
        resolved.append(e)
    return resolved, loose, broken


def attach_edge_labels(free_texts, resolved, tol):
    """游离文本 → 最近的边当标签。返回 (未归属, 归属有歧义, 多标签的边)。"""
    ambiguous = []
    for t in free_texts:
        if not resolved:
            break
        ranked = sorted(((dist_to_polyline((t["x"], t["y"]), e["pts"]), i, e)
                         for i, e in enumerate(resolved)), key=lambda r: r[0])
        d, _, cand = ranked[0]
        if d > max(tol * 2.5, 40.0):
            continue
        # 次近的边几乎同距 → 边交叉区域，归属靠几何分不出来
        if len(ranked) > 1 and ranked[1][0] <= d * 1.5 + 2.0:
            ambiguous.append((t, round(d, 1), round(ranked[1][0], 1)))
        cand["label"] = (cand["label"] + " " + t["content"]).strip() if cand["label"] else t["content"]
        t["used"] = True
    orphan = [t for t in free_texts if not t.get("used")]
    # 同一条边被塞进多个标签，同样是可疑信号（正常一条边只有一个标签）
    multi = [e for e in resolved
             if len(e["label"].split()) > 1
             and sum(1 for t in free_texts if t.get("used") and t["content"] in e["label"]) > 1]
    return orphan, ambiguous, multi


def number_nodes(nodes, resolved):
    """节点 ID：拓扑序优先（让流程起点拿到 A），同层按几何位置。
    返回几何声明顺序——读起来贴合原图布局。"""
    geo = sorted(range(len(nodes)), key=lambda k: (round(nodes[k]["bbox"][1], 1), nodes[k]["bbox"][0]))
    indeg = {i: 0 for i in range(len(nodes))}
    succ = {i: [] for i in range(len(nodes))}
    for e in resolved:
        si, di = e["src"]["idx"], e["dst"]["idx"]
        if si == di:
            continue                     # 自环不参与拓扑，否则该节点入度永不归零
        succ[si].append(di)
        indeg[di] += 1
    rank_of = {idx: r for r, idx in enumerate(geo)}
    ready = sorted([i for i in range(len(nodes)) if indeg[i] == 0], key=lambda i: rank_of[i])
    topo, seen = [], set()
    while ready:
        cur = ready.pop(0)
        if cur in seen:
            continue
        topo.append(cur)
        seen.add(cur)
        for nxt in sorted(succ[cur], key=lambda i: rank_of[i]):
            indeg[nxt] -= 1
            if indeg[nxt] <= 0 and nxt not in seen:
                ready.append(nxt)
        ready.sort(key=lambda i: rank_of[i])
    for idx in geo:                      # 环上的节点入度永不归零，按几何序补齐
        if idx not in seen:
            topo.append(idx)
            seen.add(idx)
    ids = gen_ids(len(nodes))
    for rank, idx in enumerate(topo):
        nodes[idx]["id"] = ids[rank]
    return geo


# mermaid 里有结构含义、出现在 label 里必须靠双引号包住的字符
_NEEDS_QUOTE = re.compile(r'[\[\]{}()<>|"#;:,&/\\=+*%^$@!?~`\']')


def emit_mermaid(nodes, order, containers, contained, resolved, direction):
    def decl(n):
        label = re.sub(r"\s+", " ", n["label"] or n["id"]).strip()
        if _NEEDS_QUOTE.search(label.replace("<br/>", "")):
            label = '"%s"' % label.replace('"', "&quot;")
        return n["id"] + WRAP.get(n["kind"], "[{}]").format(label)

    lines = ["flowchart %s" % direction]
    emitted = set()
    for cid in sorted(containers, key=lambda i: (nodes[i]["bbox"][1], nodes[i]["bbox"][0])):
        cn = nodes[cid]
        title = re.sub(r"\s+", " ", cn["label"] or cn["id"]).strip()
        lines.append('    subgraph %s["%s"]' % (cn["id"], title.replace('"', "&quot;")))
        for idx in order:
            if contained.get(idx) == cid and idx not in containers:
                lines.append("        " + decl(nodes[idx]))
                emitted.add(idx)
        lines.append("    end")
        emitted.add(cid)
    for idx in order:
        if idx not in emitted:
            lines.append("    " + decl(nodes[idx]))
    for e in resolved:
        body = "-.->" if e["dashed"] else "-->"
        if e["m_start"] and e["m_end"]:
            body = "<-.->" if e["dashed"] else "<-->"
        elif not e["m_end"] and not e["m_start"]:
            body = "-.-" if e["dashed"] else "---"
        if e["label"]:
            lab = re.sub(r"\s+", " ", e["label"]).strip().replace("|", "/")
            body = "%s|%s|" % (body, lab)
        lines.append("    %s %s %s" % (e["src"]["id"], body, e["dst"]["id"]))
    return "\n".join(lines)


# ===========================================================================
# 主重建
# ===========================================================================

def rebuild(c, forced_direction=None):
    report = []
    nodes, decors, n_closed = split_nodes_decors(c)
    report.append("形状 %d 个 → 节点 %d，箭头/装饰 %d" % (n_closed, len(nodes), len(decors)))

    containers, contained = find_containers(nodes)
    if containers:
        report.append("检测到容器 %d 个 → 输出为 subgraph" % len(containers))

    free_texts = assign_texts(c, nodes, containers)
    edges = build_edges(c, decors)

    if nodes:
        avg_h = sum(n["bbox"][3] - n["bbox"][1] for n in nodes) / len(nodes)
        avg_w = sum(n["bbox"][2] - n["bbox"][0] for n in nodes) / len(nodes)
    else:
        avg_h = avg_w = 36.0
    tol = max(12.0, min(avg_h, avg_w) * 0.35)

    resolved, loose, broken = match_endpoints(edges, nodes, containers, tol)
    orphan_texts, ambiguous, multi_label = attach_edge_labels(free_texts, resolved, tol)

    if forced_direction:
        direction = forced_direction
    else:
        sdx = sum(abs(e["pts"][-1][0] - e["pts"][0][0]) for e in resolved)
        sdy = sum(abs(e["pts"][-1][1] - e["pts"][0][1]) for e in resolved)
        direction = "TD" if sdy >= sdx else "LR"

    order = number_nodes(nodes, resolved)
    mermaid = emit_mermaid(nodes, order, containers, contained, resolved, direction)

    # ---- 自查 ----
    used = {e["src"]["idx"] for e in resolved} | {e["dst"]["idx"] for e in resolved}
    isolated = [nodes[i]["id"] for i in order if i not in used and i not in containers]
    unlabeled = [nodes[i]["id"] for i in order if not nodes[i]["label"]]
    report.append("节点 %d，边 %d（成功 %d，宽松匹配 %d，未匹配 %d）"
                  % (len(nodes), len(edges), len(resolved), len(loose), len(broken)))
    report.append("容差 tol=%.1f（按节点平均尺寸自适应）" % tol)
    if isolated:
        report.append("孤立节点（不连任何边，多半是端点匹配失败而非图里真的孤立）：%s" % ", ".join(isolated))
    if unlabeled:
        report.append("无文本节点：%s" % ", ".join(unlabeled))
    for e, ds, dt in loose:
        report.append("宽松匹配的边 %s -> %s（端点距节点 %.1f / %.1f，超出严格容差，请核对）"
                      % (e["src"]["id"], e["dst"]["id"], ds, dt))
    for e, ds, dt in broken:
        report.append("!! 未匹配边 起点%s 终点%s 最近节点距离 %s / %s —— 需人工补这条"
                      % (tuple(round(v, 1) for v in e["pts"][0]),
                         tuple(round(v, 1) for v in e["pts"][-1]), ds, dt))
    for t in orphan_texts:
        report.append("!! 游离文本未归属：%r @(%.1f, %.1f)" % (t["content"], t["x"], t["y"]))
    for t, d1, d2 in ambiguous:
        report.append("!! 边标签归属有歧义：%r 距最近两条边 %.1f / %.1f（边在此处交叉，"
                      "几何分不出归属）—— 需看 SVG 确认它属于哪条边" % (t["content"], d1, d2))
    for e in multi_label:
        report.append("!! 同一条边被塞进多个标签：%s -> %s 标签=%r —— 正常一条边只有一个标签，"
                      "多半是把邻边的标签也吸过来了" % (e["src"]["id"], e["dst"]["id"], e["label"]))
    for u in c.unknown:
        report.append("!! 未识别元素 <%s> @%s" % (u["tag"], tuple(round(v, 1) for v in u["bbox"])))
    for o in c.overflow:
        report.append("!! 资源触顶，图已被截断：%s —— 本次输出不是完整图，"
                      "不要把它当成全图作答" % o)

    degraded = bool(broken or orphan_texts or c.unknown or isolated
                    or ambiguous or multi_label or c.overflow)
    return mermaid, report, degraded


# ===========================================================================
# CLI
# ===========================================================================

def main(argv=None):
    ap = argparse.ArgumentParser(description="SVG 流程图 → mermaid")
    ap.add_argument("svg", help="输入 SVG 的绝对路径")
    ap.add_argument("--direction", choices=["TD", "TB", "LR", "RL", "BT"],
                    help="强制整图方向，默认按边的走向自动判定")
    args = ap.parse_args(argv)

    root, notes = load_svg(args.svg)
    data = collect(root)
    mermaid, report, degraded = rebuild(data, args.direction)

    # 只打 stdout，不提供落盘参数：重建出的 mermaid 是链路内部中间产物，
    # skill 规则明令「中间产物不外泄，严禁把路径或文件交付给用户」。
    print(mermaid)

    head = "STATUS: %s" % ("DEGRADED" if degraded else "OK")
    print("=" * 68, file=sys.stderr)
    print(head, file=sys.stderr)
    for line in notes + report:
        print("  " + line, file=sys.stderr)
    if degraded:
        print("  ↑ 带 !! 的条目必须逐条核对后补进 mermaid，严禁静默丢弃。", file=sys.stderr)
    print("=" * 68, file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
