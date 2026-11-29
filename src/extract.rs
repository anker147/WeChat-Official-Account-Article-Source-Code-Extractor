//! 核心提取：抓取微信文章页 → 定位正文 js_content → 剔除前后标配 → 输出正文 HTML 源码。
//!
//! 实现思路：用 scraper（html5ever）解析出正文子树，转换为可编辑的自建轻量 DOM（Arena），
//! 按“文档序边界”做前后标配裁剪并序列化，最大限度保留微信原有的行内样式与媒体标签。
//!
//! 裁剪原理（文档序 = 先序遍历序号）：
//! * 前标配：找到正文第一个有效文本节点 T（或起始关键词命中的节点），文档序在 T 之前的
//!   节点全部丢弃；通往 T 的祖先链只保留外壳标签，保证开头结构完整。
//! * 后标配：找到命中结束关键词的尾部容器 F（含其紧邻的无文本分隔线），文档序从 F 开始
//!   （含 F）全部丢弃；F 的祖先若在边界内已无内容，判空丢弃。

use crate::config::ExtractRules;
use anyhow::{anyhow, Context, Result};
use regex::Regex;
use scraper::{ElementRef, Html, Node, Selector};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Extracted {
    pub title: String,
    pub content_html: String,
}

// ---------------- 自建轻量 DOM ----------------

#[derive(Debug, Clone)]
enum NodeKind {
    Element {
        name: String,
        attrs: Vec<(String, String)>,
    },
    Text(String),
}

struct DomNode {
    kind: NodeKind,
    parent: usize,
    children: Vec<usize>,
}

struct Arena {
    nodes: Vec<DomNode>,
}

impl Arena {
    fn new() -> Self {
        Arena {
            nodes: vec![DomNode {
                kind: NodeKind::Element {
                    name: "#root".to_string(),
                    attrs: Vec::new(),
                },
                parent: usize::MAX,
                children: Vec::new(),
            }],
        }
    }

    fn push(&mut self, kind: NodeKind, parent: usize) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(DomNode {
            kind,
            parent,
            children: Vec::new(),
        });
        self.nodes[parent].children.push(idx);
        idx
    }
}

fn parent_of(arena: &Arena, idx: usize) -> Option<usize> {
    if idx == 0 {
        None
    } else {
        Some(arena.nodes[idx].parent)
    }
}

const VOID_ELEMENTS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
    "source", "track", "wbr",
];

/// 正文容器在 Arena 中的固定节点号（build_arena 中 #root 之后第一个压入）。
const CONTENT_ROOT_IDX: usize = 1;

/// 微信 SVG 交互组件 / 编辑器插入的隐藏占位文案（不可见的说明文字，一律剔除）。
const ARTIFACT_TEXTS: [&str; 3] = [
    "SVG布局的工具条",
    "同时可以设置宽高比",
    "达到SVG层和布局内容的完美对齐",
];

/// 含占位文案的元素，去掉占位文案后剩余非空白字符少于此数，视为纯装饰块整体剔除。
const ARTIFACT_BLOCK_MIN_CHARS: usize = 5;

/// style 中声明了不可见，整个子树剔除。
fn is_hidden_by_style(attrs: &[(String, String)]) -> bool {
    for (k, v) in attrs {
        if k.eq_ignore_ascii_case("style") {
            let re = Regex::new(r"(?i)display\s*:\s*none|visibility\s*:\s*hidden").unwrap();
            return re.is_match(v);
        }
    }
    false
}

/// style 中 height 恰为 0（SVG 交互装饰块的标志；要求 height 前是行首/分号/空白，
/// 排除 min-height/max-height）。
fn is_zero_height_style(attrs: &[(String, String)]) -> bool {
    for (k, v) in attrs {
        if k.eq_ignore_ascii_case("style") {
            let re = Regex::new(r"(?i)(?:^|[;\s])height\s*:\s*0(?:px)?\s*[;!}]").unwrap();
            return re.is_match(v);
        }
    }
    false
}

/// 子树中是否含有 svg 元素（用于识别 SVG 交互装饰块）。
fn has_descendant_svg(el: &ElementRef<'_>) -> bool {
    let mut stack: Vec<ego_tree::NodeRef<'_, Node>> = el.children().collect();
    while let Some(node) = stack.pop() {
        match node.value() {
            Node::Element(e) => {
                if e.name().eq_ignore_ascii_case("svg") {
                    return true;
                }
                for c in node.children() {
                    stack.push(c);
                }
            }
            _ => {}
        }
    }
    false
}

/// 元素子树是否“仅含编辑器占位文案”：必须确实含占位文案，且去掉占位文案后
/// 几乎没有其他实质字符（防止把含占位文案+正文的容器误删）。
fn is_artifact_only_block(el: &ElementRef<'_>) -> bool {
    let text: String = el.text().collect();
    if !ARTIFACT_TEXTS.iter().any(|kw| text.contains(kw)) {
        return false;
    }
    let residual = ARTIFACT_TEXTS.iter().fold(text, |t, kw| t.replace(kw, ""));
    residual.chars().filter(|c| !c.is_whitespace()).count() < ARTIFACT_BLOCK_MIN_CHARS
}

/// 元素是否携带可见媒体（图片/视频/音频/内嵌组件）。
fn is_media_element(name: &str) -> bool {
    matches!(
        name,
        "img" | "svg" | "video" | "audio" | "iframe" | "embed" | "canvas" | "picture"
            | "mpvideosnap" | "mpvoice" | "mp-miniprogram" | "wx-open-launch-weapp"
    )
}

fn is_vote_element(name: &str, attrs: &[(String, String)]) -> bool {
    if name == "mp-vote" || name == "mp_vote" {
        return true;
    }
    for (k, v) in attrs {
        match k.as_str() {
            "class" => {
                if v
                    .split_whitespace()
                    .any(|c| c == "vote_area" || c == "js_vote" || c == "vote_area_iframe")
                {
                    return true;
                }
            }
            "data-type" => {
                if v.eq_ignore_ascii_case("vote") {
                    return true;
                }
            }
            "id" => {
                if v == "js_vote" || v == "js_vote_area" {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 元素是否需要连同子树丢弃（投票组件、script/style、可选 iframe 等）。
fn should_drop_subtree(name: &str, attrs: &[(String, String)], drop_iframes: bool) -> bool {
    if matches!(name, "script" | "style" | "noscript" | "template") {
        return true;
    }
    if drop_iframes && matches!(name, "iframe" | "embed" | "object") {
        return true;
    }
    is_vote_element(name, attrs)
}

/// 归一化属性：data-src 写回 src（微信懒加载图片的关键）、data-lazy-bgimg 修正背景图，
/// 处理完后移除这两个懒加载属性，输出更干净。
fn normalize_attrs(attrs: &mut Vec<(String, String)>) {
    let mut data_src: Option<String> = None;
    let mut lazy_bg: Option<String> = None;
    for (k, v) in attrs.iter() {
        match k.as_str() {
            "data-src" => data_src = Some(v.clone()),
            "data-lazy-bgimg" => lazy_bg = Some(v.clone()),
            _ => {}
        }
    }
    if let Some(src) = data_src {
        match attrs.iter_mut().find(|(k, _)| k == "src") {
            Some(pair) => pair.1 = src,
            None => attrs.push(("src".to_string(), src)),
        }
    }
    if let Some(bg) = lazy_bg {
        let url = bg.replace('"', "");
        let re = Regex::new(r"(?i)background-image\s*:\s*url\([^)]*\)").unwrap();
        let mut replaced = false;
        for (k, v) in attrs.iter_mut() {
            if k.eq_ignore_ascii_case("style") {
                let new_v = re.replace_all(v, format!("background-image:url({url})").as_str());
                let mut s = new_v.to_string();
                if !re.is_match(v) {
                    if !s.trim_end().ends_with(';') && !s.trim().is_empty() {
                        s.push(';');
                    }
                    s.push_str(&format!("background-image:url({url});"));
                }
                *v = s;
                replaced = true;
            }
        }
        if !replaced {
            attrs.push(("style".to_string(), format!("background-image:url({url});")));
        }
    }
    // 懒加载属性已完成使命，移除
    attrs.retain(|(k, _)| k != "data-src" && k != "data-lazy-bgimg");
}

// ---------------- 解析为 Arena ----------------

fn build_arena(src: ElementRef<'_>, drop_iframes: bool) -> Arena {
    let mut arena = Arena::new();
    // 正文容器本身不参与“隐藏/组件剔除”（微信 js_content 初始 style 即
    // visibility:hidden，属渲染前置状态而非内容），固定占用节点 1。
    let elem = src.value();
    let name = elem.name().to_ascii_lowercase();
    let mut attrs: Vec<(String, String)> = elem
        .attrs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    normalize_attrs(&mut attrs);
    let idx = arena.push(NodeKind::Element { name, attrs }, 0);
    for child in src.children() {
        match child.value() {
            Node::Element(_) => {
                if let Some(child_el) = ElementRef::wrap(child) {
                    build_node(&mut arena, idx, child_el, drop_iframes);
                }
            }
            Node::Text(t) => {
                let text = t.text.to_string();
                if !text.trim().is_empty() {
                    arena.push(NodeKind::Text(text), idx);
                }
            }
            _ => {}
        }
    }
    arena
}

fn build_node(arena: &mut Arena, parent: usize, el: ElementRef<'_>, drop_iframes: bool) {
    let elem = el.value();
    let name = elem.name().to_ascii_lowercase();
    let mut attrs: Vec<(String, String)> = elem
        .attrs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

    if should_drop_subtree(&name, &attrs, drop_iframes) || is_hidden_by_style(&attrs) {
        return; // 连同子树整体丢弃
    }
    // SVG 交互装饰块：height:0 隐藏容器 + svg 图层，正文不会放在 height:0 里。
    // 但自身带 border/background 的除外——那是 CSS 细线分隔线的画法（svg 只是占位）。
    let own_style = attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("style"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    if is_zero_height_style(&attrs) && has_descendant_svg(&el) && !style_paints_visual(own_style) {
        return;
    }
    // 仅含编辑器占位文案的装饰块（不含实质正文）整体剔除
    if is_artifact_only_block(&el) {
        return;
    }
    normalize_attrs(&mut attrs);

    let idx = arena.push(NodeKind::Element { name, attrs }, parent);

    for child in el.children() {
        match child.value() {
            Node::Element(_) => {
                if let Some(child_el) = ElementRef::wrap(child) {
                    build_node(arena, idx, child_el, drop_iframes);
                }
            }
            Node::Text(t) => {
                let text = t.text.to_string();
                if text.trim().is_empty() {
                    continue;
                }
                // 编辑器占位说明文字（SVG 交互组件等）一律剔除
                if ARTIFACT_TEXTS.iter().any(|kw| text.contains(kw)) {
                    continue;
                }
                arena.push(NodeKind::Text(text), idx);
            }
            _ => {}
        }
    }
}

// ---------------- 工具函数 ----------------

fn node_text(arena: &Arena, idx: usize) -> String {
    let mut out = String::new();
    collect_text(arena, idx, &mut out);
    out
}

fn collect_text(arena: &Arena, idx: usize, out: &mut String) {
    match &arena.nodes[idx].kind {
        NodeKind::Text(t) => out.push_str(t),
        NodeKind::Element { .. } => {
            for &c in &arena.nodes[idx].children {
                collect_text(arena, c, out);
            }
        }
    }
}

/// 文档序（先序）节点列表。
fn doc_order(arena: &Arena, root: usize) -> Vec<usize> {
    let mut out = Vec::new();
    fn walk(arena: &Arena, idx: usize, out: &mut Vec<usize>) {
        out.push(idx);
        for &c in &arena.nodes[idx].children {
            walk(arena, c, out);
        }
    }
    walk(arena, root, &mut out);
    out
}

/// 第一个有效文本节点（非空白字符数 ≥ min_chars）。
fn first_meaningful_text_node(arena: &Arena, root: usize, min_chars: usize) -> Option<usize> {
    doc_order(arena, root).into_iter().find(|&idx| {
        matches!(&arena.nodes[idx].kind, NodeKind::Text(t)
            if t.chars().filter(|c| !c.is_whitespace()).count() >= min_chars)
    })
}

/// 最后一个包含指定关键词的文本节点。
fn last_text_node_containing(arena: &Arena, root: usize, keyword: &str) -> Option<usize> {
    doc_order(arena, root)
        .into_iter()
        .rev()
        .find(|&idx| {
            matches!(&arena.nodes[idx].kind, NodeKind::Text(t) if t.contains(keyword))
        })
}

/// 从 keyword_node 向上到 root 的路径中，文本以 keyword 开头的最高祖先。
/// 微信尾部标配通常是一个“分隔线 + 关键词标题 + 往期列表”的容器，
/// 其文本恰好以关键词开头，因此一路向上能定位到整个尾部容器。
fn tail_container(arena: &Arena, keyword_node: usize, root: usize, keyword: &str) -> usize {
    let mut best = keyword_node;
    let mut cur = parent_of(arena, keyword_node);
    while let Some(ci) = cur {
        if ci == root {
            break;
        }
        let text = node_text(arena, ci);
        if text.trim_start().starts_with(keyword) {
            best = ci;
            cur = parent_of(arena, ci);
        } else {
            break;
        }
    }
    best
}

/// 节点在兄弟中的前一个节点。
fn prev_sibling(arena: &Arena, idx: usize) -> Option<usize> {
    let p = parent_of(arena, idx)?;
    let siblings = &arena.nodes[p].children;
    let pos = siblings.iter().position(|&c| c == idx)?;
    if pos == 0 {
        None
    } else {
        Some(siblings[pos - 1])
    }
}

/// 分隔线类元素：无任何文本的元素（img/svg/hr/空 section 等）。
fn is_separator_like(arena: &Arena, idx: usize) -> bool {
    matches!(&arena.nodes[idx].kind, NodeKind::Element { .. })
        && node_text(arena, idx).trim().is_empty()
}

// ---------------- 序列化 ----------------

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn emit_open(name: &str, attrs: &[(String, String)]) -> String {
    let mut out = String::new();
    out.push('<');
    out.push_str(name);
    for (k, v) in attrs {
        out.push(' ');
        out.push_str(&escape_attr(k));
        out.push_str("=\"");
        out.push_str(&escape_attr(v));
        out.push('"');
    }
    out.push('>');
    out
}

/// 边界内的“是否有可见内容”（不计入文档序 ≥ drop_pos 的部分）。
/// 注意：`<br>` 不算可见内容（以便“只有空行”的容器被判空剔除），
/// 但 `<hr>`/媒体/带背景或边框的元素视为可见（可能是分隔线、色条等视觉元素）。
fn has_visible_content_bounded(
    arena: &Arena,
    idx: usize,
    pos_of: &HashMap<usize, usize>,
    drop_pos: usize,
) -> bool {
    if pos_of.get(&idx).copied().unwrap_or(usize::MAX) >= drop_pos {
        return false;
    }
    match &arena.nodes[idx].kind {
        NodeKind::Text(_) => true,
        NodeKind::Element { name, attrs } => {
            if is_media_element(name) || name == "hr" {
                return true;
            }
            // 带背景/边框的空元素可能是视觉分隔元素（色条、细线），保留。
            // 精确匹配属性名，避免 box-sizing:border-box 这类误判。
            for (k, v) in attrs {
                if k.eq_ignore_ascii_case("style") {
                    let re = Regex::new(
                        r"(?i)background(-color|-image)?\s*:|border(-(top|bottom|left|right))?\s*:",
                    )
                    .unwrap();
                    if re.is_match(v) {
                        return true;
                    }
                }
            }
            if name == "br" {
                return false;
            }
            arena.nodes[idx]
                .children
                .iter()
                .any(|&c| has_visible_content_bounded(arena, c, pos_of, drop_pos))
        }
    }
}

/// 带边界裁剪的序列化。
///
/// `parent_kept`：父节点是否已被保留——用于决定孤立 `<br>` 的去留：
/// 保留的父节点内部的 `<br>`（换行）正常输出；空容器里的 `<br>` 随容器一起剔除。
fn serialize_at(
    arena: &Arena,
    idx: usize,
    pos_of: &HashMap<usize, usize>,
    first_keep_pos: usize,
    shell_child: &HashMap<usize, usize>,
    drop_pos: usize,
    parent_kept: bool,
) -> String {
    let pos = match pos_of.get(&idx) {
        Some(&p) => p,
        None => return String::new(),
    };
    if pos >= drop_pos {
        return String::new();
    }
    let (name, attrs) = match &arena.nodes[idx].kind {
        NodeKind::Text(t) => return escape_text(t),
        NodeKind::Element { name, attrs } => (name.clone(), attrs.clone()),
    };
    // #root 与正文容器本身只输出内部内容（不带外壳标签，
    // 避免把 js_content 的 visibility:hidden 等初始样式带进输出）
    let is_root = name == "#root" || idx == CONTENT_ROOT_IDX;

    if pos < first_keep_pos {
        // 前标配区域：只有通往正文首节点的祖先链保留外壳。
        // 路径子节点之前的兄弟（前标配）跳过；之后的兄弟已越过正文起点，按正常逻辑序列化。
        match shell_child.get(&idx) {
            Some(&path_child) => {
                let mut out = String::new();
                if !is_root {
                    out.push_str(&emit_open(&name, &attrs));
                }
                let mut passed_path = false;
                for &c in &arena.nodes[idx].children {
                    if c == path_child {
                        out.push_str(&serialize_at(
                            arena, c, pos_of, first_keep_pos, shell_child, drop_pos, true,
                        ));
                        passed_path = true;
                    } else if passed_path {
                        out.push_str(&serialize_at(
                            arena, c, pos_of, first_keep_pos, shell_child, drop_pos, true,
                        ));
                    }
                }
                if !is_root {
                    out.push_str(&format!("</{name}>"));
                }
                out
            }
            None => String::new(),
        }
    } else {
        // 正文区域：正常序列化；判空时只计入 drop 边界之前的内容，
        // 因此“只剩尾部标配”的外层容器会被整体判空丢弃
        if name == "br" {
            // <br> 不参与判空：只在父节点被保留时输出（保住段落内换行）
            return if parent_kept { emit_open(&name, &attrs) } else { String::new() };
        }
        if !is_root && !has_visible_content_bounded(arena, idx, pos_of, drop_pos) {
            return String::new();
        }
        let open = emit_open(&name, &attrs);
        if VOID_ELEMENTS.contains(&name.as_str()) {
            return open;
        }
        let mut out = open;
        for &c in &arena.nodes[idx].children {
            out.push_str(&serialize_at(
                arena, c, pos_of, first_keep_pos, shell_child, drop_pos, true,
            ));
        }
        if !is_root {
            out.push_str(&format!("</{name}>"));
        }
        out
    }
}

// ---------------- 图片宽度限制 ----------------

/// 容器子树中的 img 元素数量。
fn count_imgs(arena: &Arena, idx: usize) -> usize {
    let mut count = 0usize;
    let mut stack: Vec<usize> = arena.nodes[idx].children.clone();
    while let Some(c) = stack.pop() {
        match &arena.nodes[c].kind {
            NodeKind::Element { name, .. } => {
                if name == "img" {
                    count += 1;
                }
                stack.extend(arena.nodes[c].children.iter().copied());
            }
            _ => {}
        }
    }
    count
}

/// 判断某祖先容器是否为“多图组合布局”（轮播 / 横向滚动条 / flex 多图行 / nowrap 多图条）。
/// 注意：很多微信模板把整篇正文包在一个大 flex 容器里（内部只有一个 width:100% 的
/// 单列子块），那不是多图组合——因此 flex 的判定要求“直接子元素中 ≥2 个含图”，
/// 即图片真的被这个 flex 容器排成了一行。
fn is_grouped_img_ancestor(
    arena: &Arena,
    idx: usize,
    class: &str,
    style: &str,
) -> bool {
    // 轮播组件类名（swiper/carousel 等）优先：不论图数一律视为组合布局
    let cl = class.to_lowercase();
    if cl.contains("swiper") || cl.contains("carousel") || cl.contains("lunbo") {
        return true;
    }
    let imgs_subtree = count_imgs(arena, idx);
    if imgs_subtree < 2 {
        return false;
    }
    let s = style.to_lowercase();
    let re_flex = Regex::new(r"display\s*:\s*(?:inline-)?flex").unwrap();
    let re_flex_col = Regex::new(r"flex-direction\s*:\s*column|flex-flow\s*:[^;]*column").unwrap();
    let re_nowrap = Regex::new(r"white-space\s*:\s*nowrap").unwrap();
    let re_overflow = Regex::new(
        r"overflow-x\s*:\s*(?:auto|scroll)|(?:^|[;\s{])overflow\s*:\s*(?:auto|scroll)",
    )
    .unwrap();
    // 横向滚动容器 / nowrap 多图条：子树含多图即视为组合
    if re_overflow.is_match(&s) || re_nowrap.is_match(&s) {
        return true;
    }
    // flex：仅当多个直接子元素各含图片（图片确实被排成一行）才算组合；
    // 纵向 column 是普通竖排，不算
    if re_flex.is_match(&s) && !re_flex_col.is_match(&s) {
        let direct = arena.nodes[idx]
            .children
            .iter()
            .filter(|&&c| count_imgs(arena, c) >= 1)
            .count();
        if direct >= 2 {
            return true;
        }
    }
    false
}

/// img 的祖先链上是否存在多图组合容器（或 swiper/carousel 类组件）。
fn has_grouped_img_ancestor(arena: &Arena, idx: usize) -> bool {
    let mut cur = parent_of(arena, idx);
    while let Some(a) = cur {
        if a == 0 {
            break;
        }
        if let NodeKind::Element { attrs, .. } = &arena.nodes[a].kind {
            let class = attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("class"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            let style = attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("style"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            if is_grouped_img_ancestor(arena, a, class, style) {
                return true;
            }
        }
        cur = parent_of(arena, a);
    }
    false
}

/// 元素自身 style 是否带 border/background（即它自己会“画出”可见线条/色块）。
/// 用于豁免 CSS 分隔线：height:0 + border 的容器是细线画法，不是 SVG 交互块。
fn style_paints_visual(style: &str) -> bool {
    let re = Regex::new(
        r"(?i)background(-color|-image)?\s*:|border(-(top|bottom|left|right))?\s*:",
    )
    .unwrap();
    re.is_match(style)
}

/// img 是否为细线/垫片类装饰图（style 中声明了极小的固定高度）。
fn is_thin_spacer_img(style: &str) -> bool {
    let re = Regex::new(r"(?i)(?:^|[;\s])height\s*:\s*([0-9.]+)px").unwrap();
    let thin = re.captures_iter(style).any(|c| {
        c[1].parse::<f64>().map(|h| h <= 3.0).unwrap_or(false)
    });
    thin
}

/// 给 img 的 style 追加宽度上限与居中（只追加、不改写原有 css 声明；
/// CSS 级联中靠后的声明生效，原有样式保持原样）。
fn add_width_limit(attrs: &mut Vec<(String, String)>, px: u32) {
    let decl = format!("max-width: {px}px !important;margin: 0 auto;");
    match attrs.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("style")) {
        Some((_, v)) => {
            let mut s = v.trim_end().to_string();
            if !s.is_empty() && !s.ends_with(';') {
                s.push(';');
            }
            s.push_str(&decl);
            *v = s;
        }
        None => attrs.push(("style".to_string(), decl)),
    }
}

/// 为不在多图组合结构中的 img 加宽度上限。
fn apply_img_width_limit(arena: &mut Arena, px: u32) {
    for idx in 1..arena.nodes.len() {
        let grouped = {
            let arena_ref = &*arena;
            let is_img = matches!(&arena_ref.nodes[idx].kind,
                NodeKind::Element { name, .. } if name == "img");
            if is_img {
                has_grouped_img_ancestor(arena_ref, idx)
            } else {
                false
            }
        };
        if !grouped {
            if let NodeKind::Element { name, attrs } = &mut arena.nodes[idx].kind {
                if name == "img" {
                    // 细线/垫片类装饰图（极小固定高度）不加限制，避免分隔线被缩短
                    let thin = attrs
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("style"))
                        .map(|(_, v)| is_thin_spacer_img(v))
                        .unwrap_or(false);
                    if !thin {
                        add_width_limit(attrs, px);
                    }
                }
            }
        }
    }
}

// ---------------- 主流程 ----------------

/// 从文章页 HTML 中提取正文。
pub fn extract_from_html(html: &str, rules: &ExtractRules) -> Result<Extracted> {
    if html.contains("环境异常") && html.contains("完成验证后即可继续访问") {
        return Err(anyhow!(
            "微信返回了环境验证页面（常见于服务器 IP 或请求过快）。请稍后在您的电脑上重试。"
        ));
    }

    let doc = Html::parse_document(html);

    // 标题：h1.rich_media_title → og:title → 未命名
    let title = {
        let h1_sel = Selector::parse("h1.rich_media_title, h1#activity-name").unwrap();
        let meta_sel = Selector::parse(r#"meta[property="og:title"]"#).unwrap();
        let h1 = doc
            .select(&h1_sel)
            .next()
            .map(|e| e.text().collect::<String>().trim().to_string())
            .filter(|s| !s.is_empty());
        h1.or_else(|| {
            doc.select(&meta_sel)
                .next()
                .and_then(|e| e.value().attr("content").map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "未命名文章".to_string())
    };

    // 正文容器：#js_content → .rich_media_content
    let js_sel = Selector::parse("#js_content").unwrap();
    let rich_sel = Selector::parse("div.rich_media_content").unwrap();
    let content_el = doc
        .select(&js_sel)
        .next()
        .or_else(|| doc.select(&rich_sel).next())
        .ok_or_else(|| {
            anyhow!(
                "未在页面中找到正文容器（js_content）。链接可能已失效，或微信返回了异常页面。"
            )
        })?;

    let mut arena = build_arena(content_el, rules.drop_iframes);
    // 图片宽度上限（0 = 不限制）；轮播/多图组合结构内的图片不限制
    if rules.img_max_width_px > 0 {
        apply_img_width_limit(&mut arena, rules.img_max_width_px);
    }
    // content 元素是 arena 的节点 1（#root 的唯一子节点）
    let content_idx = 1usize;

    let order = doc_order(&arena, 0);
    let pos_of: HashMap<usize, usize> = order
        .iter()
        .enumerate()
        .map(|(i, &n)| (n, i))
        .collect();

    // ---- 前标配：确定正文起点 T 与外壳链 ----
    let start_node = if rules.auto_skip_front {
        let kw = rules.start_keyword.trim();
        let by_kw = if kw.is_empty() {
            None
        } else {
            doc_order(&arena, content_idx).into_iter().find(|&idx| {
                matches!(&arena.nodes[idx].kind, NodeKind::Text(t) if t.contains(kw))
            })
        };
        by_kw.or_else(|| first_meaningful_text_node(&arena, content_idx, 2))
    } else {
        None
    };

    let mut shell_child: HashMap<usize, usize> = HashMap::new();
    let first_keep_pos = match start_node {
        Some(t) => {
            let mut cur = t;
            while let Some(p) = parent_of(&arena, cur) {
                shell_child.insert(p, cur);
                cur = p;
            }
            pos_of[&t]
        }
        None => 0,
    };

    // ---- 后标配：确定尾部起点 F ----
    let mut drop_node: Option<usize> = None;
    for kw in &rules.end_keywords {
        let kw = kw.trim();
        if kw.is_empty() {
            continue;
        }
        if let Some(t) = last_text_node_containing(&arena, content_idx, kw) {
            let container = tail_container(&arena, t, content_idx, kw);
            // 向前扩展：紧邻的无文本分隔线兄弟（最多回看 2 个）
            let mut start = container;
            let mut cur = container;
            let mut hops = 0;
            while hops < 2 {
                match prev_sibling(&arena, cur) {
                    Some(p) if is_separator_like(&arena, p) => {
                        start = p;
                        cur = p;
                        hops += 1;
                    }
                    _ => break,
                }
            }
            let sp = pos_of[&start];
            let better = drop_node.map(|d| sp < pos_of[&d]).unwrap_or(true);
            if better {
                drop_node = Some(start);
            }
        }
    }

    let drop_pos = drop_node.map(|d| pos_of[&d]).unwrap_or(usize::MAX);

    let html = serialize_at(&arena, 0, &pos_of, first_keep_pos, &shell_child, drop_pos, true);
    Ok(Extracted { title, content_html: html })
}

/// 抓取并提取。
pub fn fetch_and_extract(
    client: &reqwest::blocking::Client,
    url: &str,
    rules: &ExtractRules,
) -> Result<Extracted> {
    let html = crate::net::get_text(client, url)
        .with_context(|| format!("抓取文章失败：{url}"))?;
    extract_from_html(&html, rules)
}
