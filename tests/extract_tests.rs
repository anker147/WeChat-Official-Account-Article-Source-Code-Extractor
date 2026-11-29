//! extract 模块离线单元测试：模拟微信文章真实结构（前标配 GIF/分隔线、正文、
//! 投票组件、后标配分隔线+往期列表），验证裁剪边界正确。

use wx_article_extractor::config::ExtractRules;
use wx_article_extractor::extract::extract_from_html;

const SAMPLE: &str = r###"
<html>
<head>
  <title>文章页</title>
  <meta property="og:title" content="开学第一课｜信息工程学院新生入学教育纪实">
</head>
<body>
  <h1 class="rich_media_title" id="activity-name"> 开学第一课｜信息工程学院新生入学教育纪实 </h1>
  <div class="rich_media_content" id="js_content" style="visibility: hidden;">
    <section style="text-align:center;">
      <img class="front-gif" data-src="https://mmbiz.qpic.cn/gif_banner.gif" data-type="gif">
    </section>
    <section style="text-align:center;">
      <svg width="300" height="12" class="sep-svg"><path d="M0 6 H300"></path></svg>
    </section>
    <section>
      <p style="text-indent:2em;">整洁明亮的教室里，新生们正在认真聆听入学教育讲座。</p>
      <p style="text-indent:2em;">随后各班班主任介绍了学院概况。<img class="body-img" data-src="https://mmbiz.qpic.cn/body_photo.jpg" data-ratio="1.2"></p>
      <mp-vote appid="vote123"><section><p>投票组件内容</p></section></mp-vote>
      <div class="vote_area"><p>旧版投票</p></div>
      <iframe class="video_iframe" data-src="https://mp.weixin.qq.com/mp/readtemplate?t=pages/video_player" data-w="640"></iframe>
    </section>
    <section style="text-align:center;">
      <img class="tail-separator" data-src="https://mmbiz.qpic.cn/tail_sep.png">
    </section>
    <section style="text-align:center;">
      <p><strong>点击回顾精彩往期</strong></p>
      <p>往期文章一：<a href="https://mp.weixin.qq.com/s/aaa">点击链接</a></p>
      <p>往期文章二：<a href="https://mp.weixin.qq.com/s/bbb">点击链接</a></p>
    </section>
  </div>
</body>
</html>
"###;

#[test]
fn extracts_body_between_front_and_tail_standard() {
    let rules = ExtractRules::default();
    let out = extract_from_html(SAMPLE, &rules).unwrap();

    // 标题来自 h1
    assert_eq!(out.title, "开学第一课｜信息工程学院新生入学教育纪实");

    // 正文从"整洁明亮的教室"开始
    assert!(out.content_html.contains("整洁明亮的教室"));

    // 正文内媒体保留，data-src 已写回 src
    assert!(out.content_html.contains(r#"src="https://mmbiz.qpic.cn/body_photo.jpg""#));
    // 视频 iframe 保留（默认不剔除）
    assert!(out.content_html.contains("video_iframe"));

    // 前标配被剔除：GIF 与 SVG 分隔线
    assert!(!out.content_html.contains("gif_banner"));
    assert!(!out.content_html.contains("sep-svg"));

    // 投票组件被剔除
    assert!(!out.content_html.contains("mp-vote"));
    assert!(!out.content_html.contains("vote_area"));
    assert!(!out.content_html.contains("投票组件内容"));

    // 后标配被剔除：分隔线 + 往期列表
    assert!(!out.content_html.contains("tail_sep"));
    assert!(!out.content_html.contains("点击回顾精彩往期"));
    assert!(!out.content_html.contains("往期文章一"));

    // 不带 js_content 外壳（避免携带微信初始隐藏样式），直接从正文元素开始
    assert!(!out.content_html.contains("js_content"));
    assert!(!out.content_html.contains("visibility: hidden"));
}

#[test]
fn start_keyword_restricts_front_cut() {
    let rules = ExtractRules {
        start_keyword: "随后各班班主任".to_string(),
        ..ExtractRules::default()
    };
    let out = extract_from_html(SAMPLE, &rules).unwrap();
    assert!(out.content_html.contains("随后各班班主任"));
    assert!(!out.content_html.contains("整洁明亮的教室"));
    assert!(!out.content_html.contains("点击回顾精彩往期"));
}

#[test]
fn tail_inside_one_wrapper_with_inner_separator() {
    // 尾部标配（分隔线+关键词+往期）整体包在一个 wrapper 里
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <section><img class="gif" data-src="https://x/gif.gif"></section>
      <section><p>正文第一段，足够长的有效文本内容。</p></section>
      <section>
        <img data-src="https://x/inner_sep.png">
        <p>点击回顾精彩往期</p>
        <p><a href="https://x/old">往期推荐</a></p>
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains("正文第一段"));
    assert!(!out.content_html.contains("inner_sep"));
    assert!(!out.content_html.contains("点击回顾精彩往期"));
    assert!(!out.content_html.contains("gif.gif"));
}

#[test]
fn giant_single_section_wrapper() {
    // 整篇文章包在同一个 section 中（微信常见结构）
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <section style="background:#fff;">
        <img class="gif" data-src="https://x/gif.gif">
        <p>整洁的校园里举行了一场别开生面的活动。</p>
        <img data-src="https://x/sep.png">
        <p>点击回顾精彩往期</p>
        <p>往期内容列表</p>
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains("整洁的校园"));
    assert!(out.content_html.contains("section"));
    assert!(!out.content_html.contains("gif.gif"));
    assert!(!out.content_html.contains("sep.png"));
    assert!(!out.content_html.contains("点击回顾精彩往期"));
    assert!(!out.content_html.contains("往期内容列表"));
}

#[test]
fn no_tail_keyword_keeps_tail() {
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>这是一篇没有尾部标配的文章，内容完整保留。</p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains("内容完整保留"));
}

#[test]
fn drop_iframes_option() {
    let rules = ExtractRules {
        drop_iframes: true,
        ..ExtractRules::default()
    };
    let out = extract_from_html(SAMPLE, &rules).unwrap();
    assert!(!out.content_html.contains("iframe"));
    // 图片不受影响
    assert!(out.content_html.contains("body_photo.jpg"));
}

#[test]
fn front_cut_disabled_keeps_front() {
    let rules = ExtractRules {
        auto_skip_front: false,
        ..ExtractRules::default()
    };
    let out = extract_from_html(SAMPLE, &rules).unwrap();
    assert!(out.content_html.contains("gif_banner"));
    assert!(out.content_html.contains("整洁明亮的教室"));
}

#[test]
fn lazy_background_image_normalized() {
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>开头一段有效的正文文本。</p>
      <section data-lazy-bgimg="https://mmbiz.qpic.cn/bg_real.jpg" style="background-color:#f7f7f7;">
        <p>背景图段落。</p>
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains("background-image:url(https://mmbiz.qpic.cn/bg_real.jpg)"));
    assert!(out.content_html.contains("background-color:#f7f7f7"));
}

#[test]
fn og_title_fallback() {
    let html = r###"
    <html><head><meta property="og:title" content="仅存在 og 标题的文章"></head><body>
    <div id="js_content"><p>只有一段正文内容。</p></div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert_eq!(out.title, "仅存在 og 标题的文章");
}

#[test]
fn svg_artifact_helper_text_removed() {
    // 微信 SVG 交互组件的隐藏占位文案会被剔除，且不再被误判为正文开头
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <section style="height: 0px;overflow: visible;">
        <p style="text-align: center;"><span leaf="">SVG布局的工具条上可以设置动画各种参数</span><span leaf=""><br></span><span leaf="">同时可以设置宽高比，达到SVG层和布局内容的完美对齐</span></p>
      </section>
      <section><img class="gif" data-src="https://x/gif.gif"></section>
      <section><p>这才是真正的正文第一段内容。</p></section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(!out.content_html.contains("SVG布局的工具条"));
    assert!(!out.content_html.contains("同时可以设置宽高比"));
    assert!(out.content_html.contains("这才是真正的正文第一段内容"));
    // 占位文案剔除后，前标配（gif）应能被正确识别并剔除
    assert!(!out.content_html.contains("gif.gif"));
}

#[test]
fn display_none_subtree_removed() {
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>正常正文段落。</p>
      <section style="display: none;"><p>隐藏内容不应出现在输出中</p></section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains("正常正文段落"));
    assert!(!out.content_html.contains("隐藏内容不应出现在输出中"));
}

#[test]
fn js_content_wrapper_not_emitted() {
    // 输出不应包含 js_content 外壳（避免携带 visibility:hidden 等初始样式）
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div class="rich_media_content" id="js_content" style="visibility: hidden; opacity: 0;">
      <p>正文内容而已。</p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(!out.content_html.contains("js_content"));
    assert!(!out.content_html.contains("visibility"));
    assert!(out.content_html.contains("正文内容而已。"));
}

#[test]
fn br_only_trailing_noise_pruned() {
    // 尾部只含空行的结构被剔除；段落内部的换行 <br> 保留
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <section>
        <p>第一段<br>有换行的正文内容。</p>
        <section style="margin-top: 10px;text-align: right;"><span leaf=""><br></span></section>
        <p style="text-align: right;"><span leaf=""><br></span></p>
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    // 段落内换行保留
    assert!(out.content_html.contains("<br"));
    // 正文保留
    assert!(out.content_html.contains("有换行的正文内容"));
    // 纯空行容器整体剔除：不再有第二处 br-only 的结构
    assert_eq!(out.content_html.matches("<br").count(), 1);
}

#[test]
fn data_src_removed_after_normalization() {
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>图片段落<img data-src="https://mmbiz.qpic.cn/pic.jpg" data-ratio="1.5"></p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains(r#"src="https://mmbiz.qpic.cn/pic.jpg""#));
    assert!(!out.content_html.contains("data-src"));
    // 其他 data-* 属性保留
    assert!(out.content_html.contains(r#"data-ratio="1.5""#));
}

#[test]
fn svg_interactive_banner_block_removed() {
    // 135/SVG 交互装饰块（height:0 隐藏容器 + svg 图层 + 渐变横幅文字）整体剔除，
    // 即使块内有真实但装饰性的短文字（如活动横幅标题），也不应被当作正文起点
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <section style="margin-bottom: 0px;text-align: center;">
        <section style="height: 0px;overflow: visible;">
          <section style="display: flex;flex-flow: row;">
            <p style="text-align: center;"><span leaf="">SVG布局的工具条上可以设置动画各种参数</span></p>
          </section>
          <svg width="100%" xmlns="http://www.w3.org/2000/svg">
            <foreignObject width="100%" height="100%">
              <p style="font-size: 28px;background-image: linear-gradient(90deg, rgb(0,255,184) 20%, rgb(0,0,0) 90%);">
                <span leaf="">绘文明新风</span>
              </p>
            </foreignObject>
          </svg>
          <img data-src="https://mmbiz.qpic.cn/banner.png">
        </section>
        <section><p>整洁明亮的教室里，新生们正在认真聆听入学教育。</p></section>
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    // 装饰块整体消失
    assert!(!out.content_html.contains("绘文明新风"));
    assert!(!out.content_html.contains("banner.png"));
    assert!(!out.content_html.contains("linear-gradient"));
    assert!(!out.content_html.contains("<svg"));
    assert!(!out.content_html.contains("SVG布局的工具条"));
    // 正文保留且为输出起点
    assert!(out.content_html.contains("整洁明亮的教室"));
}

#[test]
fn artifact_only_block_without_svg_removed() {
    // 仅含占位文案的装饰块（无 svg）也整体剔除
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <section><span>同时可以设置宽高比，达到SVG层和布局内容的完美对齐</span></section>
      <section><p>真正的正文内容从这里开始，足够长的一段文字。</p></section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(!out.content_html.contains("宽高比"));
    assert!(out.content_html.contains("真正的正文内容"));
}

#[test]
fn normal_svg_content_without_zero_height_kept() {
    // 不带 height:0 的正常内联 svg（如图片式分隔线，在正文区域内）应保留
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>第一段正文内容，足够长的有效文字。</p>
      <p><svg width="300" height="12"><path d="M0 6 H300"></path></svg></p>
      <p>第二段正文内容，同样足够长的有效文字。</p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains("<svg"));
    assert!(out.content_html.contains("第一段正文内容"));
    assert!(out.content_html.contains("第二段正文内容"));
}

// ---------------- 图片宽度限制 ----------------

#[test]
fn img_width_limit_added_to_normal_images() {
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>正文段落一，足够长的有效文字。<img data-src="https://mmbiz.qpic.cn/a.jpg" style="width: 677px;"></p>
      <p>正文段落二，足够长的有效文字。<img data-src="https://mmbiz.qpic.cn/b.jpg"></p>
      <p>正文段落三。<img data-src="https://mmbiz.qpic.cn/c.jpg" style="max-width: 100%;"></p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    // 有 style 的：在末尾追加（原有声明原样保留），并带居中 margin
    assert!(out.content_html.contains(r#"style="width: 677px;max-width: 500px !important;margin: 0 auto;""#));
    // 无 style 的：新增 style
    assert!(out.content_html.contains(r#"style="max-width: 500px !important;margin: 0 auto;""#));
    // 原有 max-width: 100% 不被改写（追加式，不删原有声明）
    assert!(out.content_html.contains("max-width: 100%;max-width: 500px !important;margin: 0 auto;"));
    assert_eq!(out.content_html.matches("max-width: 500px !important").count(), 3);
    assert_eq!(out.content_html.matches("margin: 0 auto;").count(), 3);
}

#[test]
fn img_width_limit_skipped_in_multi_image_flex_row() {
    // flex 行内含 2 张图（轮播/多图组合）→ 不加限制；flex 单图（居中排版）→ 加限制
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>开头正文，足够长的有效文字。</p>
      <section style="display: flex;justify-content: center;">
        <section><img data-src="https://mmbiz.qpic.cn/car1.jpg"></section>
        <section><img data-src="https://mmbiz.qpic.cn/car2.jpg"></section>
        <section><img data-src="https://mmbiz.qpic.cn/car3.jpg"></section>
      </section>
      <section style="display: flex;justify-content: center;">
        <img data-src="https://mmbiz.qpic.cn/single.jpg">
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    // 轮播组图片不受限（精确检查 img 标签本身）
    for name in ["car1", "car2", "car3"] {
        let tag = format!(r#"src="https://mmbiz.qpic.cn/{name}.jpg""#);
        assert!(
            out.content_html.contains(&tag),
            "轮播图 {name} 应保留在输出中"
        );
        assert!(
            !out
                .content_html
                .contains(&format!(r#"{tag} style="max-width"#)),
            "轮播图 {name} 不应带 max-width"
        );
    }
    // 单图 flex（居中排版）受限
    assert!(
        out.content_html
            .contains(r#"src="https://mmbiz.qpic.cn/single.jpg" style="max-width: 500px !important;margin: 0 auto;""#)
    );
}

#[test]
fn img_width_limit_skipped_in_scroll_strip_and_swiper() {
    // 横向滚动条（overflow-x: auto + 多图）与 swiper 类组件 → 不加限制
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>开头正文，足够长的有效文字。</p>
      <section style="overflow-x: auto;">
        <section style="white-space: nowrap;">
          <img data-src="https://mmbiz.qpic.cn/s1.jpg">
          <img data-src="https://mmbiz.qpic.cn/s2.jpg">
        </section>
      </section>
      <section class="swiper-container swiper">
        <img data-src="https://mmbiz.qpic.cn/sw1.jpg">
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(!out.content_html.contains("max-width: 500px"));
    assert!(out.content_html.contains("s1.jpg") && out.content_html.contains("sw1.jpg"));
}

#[test]
fn img_width_limit_applied_in_flex_column() {
    // 纵向 flex（column）是普通竖排，不算多图组合 → 仍加限制
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>开头正文，足够长的有效文字。</p>
      <section style="display: flex;flex-direction: column;">
        <img data-src="https://mmbiz.qpic.cn/v1.jpg">
        <img data-src="https://mmbiz.qpic.cn/v2.jpg">
      </section>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert_eq!(out.content_html.matches("max-width: 500px !important").count(), 2);
}

#[test]
fn img_width_limit_disabled_when_zero() {
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>正文段落。<img data-src="https://mmbiz.qpic.cn/a.jpg"></p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules {
        img_max_width_px: 0,
        ..ExtractRules::default()
    };
    let out = extract_from_html(html, &rules).unwrap();
    assert!(!out.content_html.contains("max-width"));
    assert!(!out.content_html.contains("margin: 0 auto"));
}

#[test]
fn thin_divider_img_not_limited() {
    // 以极小固定高度绘制的分隔线图片，不应被缩短
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>开头正文，足够长的有效文字。</p>
      <img data-src="https://mmbiz.qpic.cn/line.png" style="width: 100%;height: 1px;">
      <p>后续正文，足够长的有效文字。<img data-src="https://mmbiz.qpic.cn/normal.jpg"></p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    // 分隔线图片保持原样（src 写回后位于 style 之后）
    assert!(out.content_html.contains(r#"style="width: 100%;height: 1px;" src="https://mmbiz.qpic.cn/line.png""#));
    // 普通图片正常受限
    assert!(out.content_html.contains(r#"normal.jpg" style="max-width: 500px !important;margin: 0 auto;""#));
}

#[test]
fn css_divider_with_zero_height_and_border_kept() {
    // height:0 + border + svg 占位 = CSS 细线分隔线画法，不能被当作 SVG 交互块剔除
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>开头正文，足够长的有效文字。</p>
      <section style="height: 0px;border-bottom: 1px solid rgb(51, 66, 102);margin: 10px 0;">
        <svg viewBox="0 0 1 1" style="float:left;line-height:0;width:0;vertical-align:top;"></svg>
      </section>
      <p>后续正文，足够长的有效文字。</p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(out.content_html.contains("border-bottom: 1px solid rgb(51, 66, 102)"));
    assert!(out.content_html.contains("后续正文，足够长的有效文字"));
}

#[test]
fn zero_height_svg_banner_still_removed() {
    // 不带 border/background 的 height:0 + svg 块仍是交互装饰，剔除
    let html = r###"
    <html><head><meta property="og:title" content="测试"></head><body>
    <div id="js_content">
      <p>开头正文，足够长的有效文字。</p>
      <section style="height: 0px;overflow: visible;">
        <svg width="100%"><foreignObject><p>横幅装饰文字</p></foreignObject></svg>
      </section>
      <p>后续正文，足够长的有效文字。</p>
    </div>
    </body></html>
    "###;
    let rules = ExtractRules::default();
    let out = extract_from_html(html, &rules).unwrap();
    assert!(!out.content_html.contains("横幅装饰文字"));
    assert!(out.content_html.contains("后续正文，足够长的有效文字"));
}
