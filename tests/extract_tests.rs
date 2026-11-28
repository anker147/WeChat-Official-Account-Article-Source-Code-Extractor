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
