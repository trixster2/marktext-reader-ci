//! WebView 混合渲染层：原版 muya 是 TypeScript、KaTeX/Mermaid 是 JS 库，
//! 无法直接塞进 egui 原生渲染。路线与 MarkText 本身一致——Web 层负责
//! 富块真渲染与逐字编辑光标（contenteditable + Selection API），Rust 负责
//! 解析、文件与窗口。本机缺 webkit2gtk，wry 内嵌编译不了，故页面按
//! WebView-ready 生成（带 IPC 桥 stub），由系统浏览器/WebView 宿主打开；
//! 装有 webkit2gtk 的机器上可直接换 wry 宿主，页面零改动。
//! 资源为本地 vendored 文件，版本与原版 muya package.json 一致：
//! katex 0.19.1（MIT，含 contrib/mhchem 化学式扩展，与原版 mathPreview/
//! inlineMath 的 import 一致）、mermaid 12.2.0（MIT），许可证见
//! assets/LICENSE-*.txt。PlantUML 与原版一样是服务器渲染（muya 默认
//! https://www.plantuml.com/plantuml，可配 plantumlServer）；本地无
//! Java/PlantUML 运行时，故默认不联网：占位卡展示源码，可导出 .puml，
//! 用户显式点击才走在线服务器，或填本地服务器地址后自动渲染。
//! 编码器 assets/plantuml-encoder.js 为自研实现，线路格式与原版
//! plantuml-encoder 一致（deflate-raw + PlantUML 专用字母表）。

use reader_core::Document;
use std::path::{Path, PathBuf};

const KATEX_JS: &[u8] = include_bytes!("../assets/katex.min.js");
const KATEX_CSS: &[u8] = include_bytes!("../assets/katex.min.css");
const MHCHEM_JS: &[u8] = include_bytes!("../assets/mhchem.min.js");
const MERMAID_JS: &[u8] = include_bytes!("../assets/mermaid.min.js");
const PLANTUML_ENCODER_JS: &[u8] = include_bytes!("../assets/plantuml-encoder.js");
const LICENSE_KATEX: &[u8] = include_bytes!("../assets/LICENSE-katex.txt");
const LICENSE_MERMAID: &[u8] = include_bytes!("../assets/LICENSE-mermaid.txt");

macro_rules! font {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../assets/fonts/", $name)) as &[u8],
        )
    };
}
const FONTS: &[(&str, &[u8])] = &[
    font!("KaTeX_AMS-Regular.woff2"),
    font!("KaTeX_Caligraphic-Bold.woff2"),
    font!("KaTeX_Caligraphic-Regular.woff2"),
    font!("KaTeX_Fraktur-Bold.woff2"),
    font!("KaTeX_Fraktur-Regular.woff2"),
    font!("KaTeX_Main-Bold.woff2"),
    font!("KaTeX_Main-BoldItalic.woff2"),
    font!("KaTeX_Main-Italic.woff2"),
    font!("KaTeX_Main-Regular.woff2"),
    font!("KaTeX_Math-BoldItalic.woff2"),
    font!("KaTeX_Math-Italic.woff2"),
    font!("KaTeX_SansSerif-Bold.woff2"),
    font!("KaTeX_SansSerif-Italic.woff2"),
    font!("KaTeX_SansSerif-Regular.woff2"),
    font!("KaTeX_Script-Regular.woff2"),
    font!("KaTeX_Size1-Regular.woff2"),
    font!("KaTeX_Size2-Regular.woff2"),
    font!("KaTeX_Size3-Regular.woff2"),
    font!("KaTeX_Size4-Regular.woff2"),
    font!("KaTeX_Typewriter-Regular.woff2"),
];

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 生成 WebView 页面：KaTeX 真排版（含 mhchem）、Mermaid 全图种、
/// PlantUML 占位/服务器渲染、contenteditable 逐字编辑。
/// 公式/图表双击可改源码并重渲染；保存走 IPC 桥或下载 HTML，
/// 源码保存在 data-tex/data-code 中，保存后重开可再次真渲染。
pub fn editor_page(doc: &Document, title: &str) -> String {
    PAGE.replace("__TITLE__", &esc(title))
        .replace("__BODY__", &doc.to_html())
}

const PAGE: &str = r#"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8">
<title>__TITLE__</title>
<link rel="stylesheet" href="assets/katex.min.css">
<style>
body{font-family:-apple-system,"Noto Sans CJK SC","Microsoft YaHei",sans-serif;margin:0;color:#24292f;background:#fff}
#bar{position:sticky;top:0;background:#f6f8fa;border-bottom:1px solid #d0d7de;padding:4px 12px;display:flex;gap:8px;align-items:center;z-index:10}
#bar button{min-height:32px;padding:6px 12px;border:1px solid #d0d7de;border-radius:4px;background:#fff;cursor:pointer;font-size:14px}
#bar button:hover{border-color:#0969da;background:#eef4fb}
#bar button:focus-visible{outline:2px solid #0969da;outline-offset:1px}
#bar .hint{color:#57606a;font-size:12px;margin-left:auto}
article{max-width:760px;margin:0 auto;padding:32px 24px 80px;line-height:1.65;font-size:16px;outline:none}
article p{margin:0 0 12px}
article h1{font-size:30px;line-height:1.2;margin:32px 0 8px}
article h2{font-size:24px;line-height:1.2;margin:24px 0 8px}
article h3{font-size:20px;line-height:1.25;margin:20px 0 8px}
article h4{font-size:18px;line-height:1.3;margin:16px 0 8px}
article li{margin:4px 0}
article:focus{outline:none}
pre{background:#f6f8fa;padding:12px 16px;border-radius:8px;overflow:auto;line-height:1.5}
code{background:#eff1f3;padding:2px 4px;border-radius:4px}
pre code{background:none;padding:0}
table{border-collapse:collapse}th,td{border:1px solid #d0d7de;padding:8px 12px}
blockquote{border-left:4px solid #d0d7de;margin:0 0 12px;padding-left:16px;color:#57606a}
.math,.mermaid,.plantuml,.vega-lite,.flowchart,.sequence{cursor:pointer}
div.math{overflow-x:auto;padding:4px 0}
.mermaid,.plantuml{text-align:center;overflow-x:auto}
.mermaid svg,.plantuml img{max-width:100%;height:auto}
.math-error{color:#cf222e;background:#ffebe9;border:1px solid #ffcecb;border-radius:6px;padding:2px 8px;font-size:14px}
div.math .math-error{display:block;padding:8px 12px;white-space:pre-wrap}
.math-empty,.diagram-empty{color:#656d76;font-style:italic;text-align:center}
.diagram-card{border:1px solid #d0d7de;border-radius:8px;padding:12px 16px;margin:12px 0;text-align:left;background:#f6f8fa}
.diagram-card .diagram-head{font-weight:600;margin-bottom:8px}
.diagram-card .diagram-note{color:#57606a;font-size:12px;margin:8px 0}
.diagram-card pre{margin:8px 0;background:#fff;border:1px solid #d0d7de;cursor:text}
.diagram-error{color:#cf222e;white-space:pre-wrap;font-size:14px}
.diagram-tools{display:flex;gap:8px;flex-wrap:wrap;margin-top:8px;justify-content:center}
.diagram-card .diagram-tools{justify-content:flex-start}
.diagram-tools button{min-height:32px;padding:6px 12px;border:1px solid #d0d7de;border-radius:4px;background:#fff;cursor:pointer;font-size:14px}
.markdown-alert{border-left:4px solid #0969da;padding:8px 16px;background:#ddf4ff55}
</style></head><body>
<div id="bar">
<button onclick="cmd('bold')"><b>B</b></button>
<button onclick="cmd('italic')"><i>I</i></button>
<button onclick="cmd('strikeThrough')"><s>S</s></button>
<button onclick="cmd('formatBlock','h1')">H1</button>
<button onclick="cmd('formatBlock','h2')">H2</button>
<button onclick="cmd('undo')">撤销</button>
<button onclick="cmd('redo')">重做</button>
<button onclick="save()">保存 HTML</button>
<span class="hint" id="hint">逐字编辑 · 双击公式/图表改源码 · KaTeX/Mermaid 真渲染</span>
</div>
<article id="doc" contenteditable="true" spellcheck="false">
__BODY__
</article>
<script src="assets/katex.min.js"></script>
<script src="assets/mhchem.min.js"></script>
<script src="assets/mermaid.min.js"></script>
<script src="assets/plantuml-encoder.js"></script>
<script>
'use strict';
var stats = {math:0, mathError:0, mermaid:0, mermaidError:0,
             plantuml:0, plantumlRendered:0, diagramPlaceholder:0};
window.__readerRenderStats = stats;

function cmd(c,v){document.execCommand(c,false,v||null);document.getElementById('doc').focus();}
function escHtml(s){return s.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');}
function download(name, content, type){
  var a=document.createElement('a');
  a.href=URL.createObjectURL(new Blob([content],{type:type||'text/plain;charset=utf-8'}));
  a.download=name; a.click(); setTimeout(function(){URL.revokeObjectURL(a.href);},4000);
}
function tools(buttons){
  var bar=document.createElement('div'); bar.className='diagram-tools';
  buttons.forEach(function(b){
    var btn=document.createElement('button'); btn.type='button'; btn.textContent=b[0];
    btn.onclick=function(e){e.stopPropagation(); b[1]();}; bar.appendChild(btn);
  });
  return bar;
}

/* ---------- KaTeX：与原版一致，解析错误透传 KaTeX 原始信息 ---------- */
function renderMath(el){
  var tex=el.dataset.tex||'', display=el.tagName==='DIV';
  el.classList.remove('math-error');
  if(!tex.trim()){
    el.innerHTML='<span class="math-empty">&lt; 空数学公式 &gt;</span>';
    return;
  }
  try{
    katex.render(tex, el, {displayMode:display, throwOnError:true});
    stats.math++;
  }catch(e){
    stats.mathError++;
    var msg=(e&&e.message)||'无效的数学公式';
    if(display){
      el.innerHTML='<div class="math-error">'+escHtml(msg)+'</div>';
    }else{
      /* 行内错误保持紧凑不撑行高，原因放 title（原版 inlineMath 同款处理） */
      el.innerHTML='<span class="math-error" title="'+escHtml(msg).replace(/"/g,'&quot;')
        +'">&lt;无效的数学公式&gt;</span>';
    }
  }
}
document.querySelectorAll('.math').forEach(function(el){
  if(el.dataset.tex===undefined){
    var raw=el.textContent.trim();
    if(raw.startsWith('$$')&&raw.endsWith('$$')&&raw.length>=4) raw=raw.slice(2,-2);
    else if(raw.startsWith('$')&&raw.endsWith('$')&&raw.length>=2) raw=raw.slice(1,-1);
    el.dataset.tex=raw.trim();
  }
  el.contentEditable='false';
  renderMath(el);
  el.ondblclick=function(){
    var t=prompt('公式 TeX', el.dataset.tex);
    if(t!==null){el.dataset.tex=t; renderMath(el);}
  };
});

/* ---------- Mermaid：严格模式 + 串行队列（原版 renderMermaid 同款） ---------- */
mermaid.initialize({startOnLoad:false, securityLevel:'strict', theme:'default'});
var mermaidQueue=Promise.resolve(), mermaidSeq=0;
function renderMermaid(el){
  var code=el.dataset.code||'';
  var job=mermaidQueue.then(async function(){
    el.querySelectorAll('.diagram-tools').forEach(function(n){n.remove();});
    if(!code.trim()){
      el.innerHTML='<div class="diagram-empty">&lt; 空 Mermaid 图表 &gt;</div>';
      return;
    }
    try{
      await mermaid.parse(code);
      var out=await mermaid.render('mu-mermaid-'+(++mermaidSeq), code, el);
      el.innerHTML=out.svg;
      if(out.bindFunctions) out.bindFunctions(el);
      var svg=el.querySelector('svg');
      if(svg){
        if(!svg.getAttribute('viewBox')){
          var w=parseFloat(svg.getAttribute('width')), h=parseFloat(svg.getAttribute('height'));
          if(w>0&&h>0) svg.setAttribute('viewBox','0 0 '+w+' '+h);
        }
        el.setAttribute('role','img');
        el.setAttribute('aria-label','Mermaid 图表');
      }
      stats.mermaid++;
      el.appendChild(tools([['导出 SVG', function(){
        var s=el.querySelector('svg');
        if(s) download('mermaid.svg',
          new XMLSerializer().serializeToString(s),'image/svg+xml;charset=utf-8');
      }]]));
    }catch(e){
      stats.mermaidError++;
      el.innerHTML='<div class="diagram-card"><div class="diagram-head">Mermaid 渲染失败</div>'
        +'<div class="diagram-error">'+escHtml((e&&e.message)||String(e))+'</div>'
        +'<pre>'+escHtml(code)+'</pre>'
        +'<div class="diagram-note">双击修改源码后自动重渲染。</div></div>';
    }
  });
  mermaidQueue=job.catch(function(){});
  return job;
}
var mermaidJobs=[];
document.querySelectorAll('.mermaid').forEach(function(el){
  if(el.dataset.code===undefined) el.dataset.code=el.textContent.trim();
  el.contentEditable='false';
  el.ondblclick=function(){
    var t=prompt('Mermaid 源码', el.dataset.code);
    if(t!==null){el.dataset.code=t; renderMermaid(el);}
  };
  mermaidJobs.push(renderMermaid(el));
});

/* ---------- PlantUML：原版为服务器渲染；默认占位+导出，不擅自联网 ---------- */
var PLANTUML_ONLINE='https://www.plantuml.com/plantuml';
function plantumlServer(){
  var s=window.__plantumlServer||'';
  if(!s){ try{ s=localStorage.getItem('plantumlServer')||''; }catch(e){ s=''; } }
  return /^https?:\/\//i.test(s)?s:'';
}
async function renderPlantuml(el, serverOverride){
  var code=el.dataset.code||'';
  stats.plantuml++;
  if(!code.trim()){
    el.innerHTML='<div class="diagram-empty">&lt; 空 PlantUML 图表 &gt;</div>';
    return;
  }
  var server=serverOverride||plantumlServer();
  var card=function(note){
    el.innerHTML='<div class="diagram-card"><div class="diagram-head">PlantUML</div>'
      +(note?'<div class="diagram-note">'+escHtml(note)+'</div>':'')
      +'<pre>'+escHtml(code)+'</pre></div>';
    el.querySelector('.diagram-card').appendChild(tools([
      ['在线渲染（plantuml.com）', function(){ renderPlantuml(el, PLANTUML_ONLINE); }],
      ['设置本地服务器', function(){
        var s=prompt('PlantUML 服务器地址（本地渲染，如 http://localhost:8080/plantuml；留空清除）',
                     plantumlServer()||'http://localhost:8080/plantuml');
        if(s===null) return;
        s=s.trim().replace(/\/+$/,'');
        if(s&&!/^https?:\/\//.test(s)){alert('地址须以 http:// 或 https:// 开头');return;}
        try{ s?localStorage.setItem('plantumlServer',s)
              :localStorage.removeItem('plantumlServer'); }catch(e){}
        document.querySelectorAll('.plantuml').forEach(function(p){renderPlantuml(p);});
      }],
      ['导出 .puml', function(){ download('diagram.puml', code); }],
      ['复制源码', function(){
        if(navigator.clipboard) navigator.clipboard.writeText(code);
      }]
    ]));
  };
  if(!server){
    card('本地未配置 PlantUML 服务器（原版同样依赖服务器渲染）。'
       + '点“在线渲染”会把源码发送到 plantuml.com；也可填本地服务器地址自动渲染。双击可改源码。');
    return;
  }
  try{
    var svgUrl=await PlantumlEncoder.url(server, code, 'svg');
    var pngUrl=await PlantumlEncoder.url(server, code, 'png');
    el.innerHTML='';
    var img=document.createElement('img');
    img.alt='PlantUML 图表'; img.src=svgUrl;
    img.onerror=function(){ card('PlantUML 服务器无响应或返回错误：'+server); };
    img.onload=function(){ stats.plantumlRendered++; };
    el.appendChild(img);
    el.appendChild(tools([
      ['打开 SVG', function(){ window.open(svgUrl,'_blank','noopener,noreferrer'); }],
      ['打开 PNG', function(){ window.open(pngUrl,'_blank','noopener,noreferrer'); }],
      ['导出 .puml', function(){ download('diagram.puml', code); }]
    ]));
  }catch(e){
    card('PlantUML 编码失败：'+((e&&e.message)||e));
  }
}
document.querySelectorAll('.plantuml').forEach(function(el){
  if(el.dataset.code===undefined) el.dataset.code=el.textContent.trim();
  el.contentEditable='false';
  el.ondblclick=function(){
    var t=prompt('PlantUML 源码', el.dataset.code);
    if(t!==null){el.dataset.code=t; renderPlantuml(el);}
  };
  renderPlantuml(el);
});

/* ---------- 其余原版图种：未内置渲染器时占位+导出源码，不裸奔 ---------- */
[['vega-lite','Vega-Lite'],['flowchart','Flowchart'],['sequence','Sequence']].forEach(function(pair){
  document.querySelectorAll('.'+pair[0]).forEach(function(el){
    if(el.dataset.code===undefined) el.dataset.code=el.textContent.trim();
    el.contentEditable='false';
    stats.diagramPlaceholder++;
    var code=el.dataset.code;
    el.innerHTML='<div class="diagram-card"><div class="diagram-head">'+pair[1]+'</div>'
      +'<div class="diagram-note">本地未内置 '+pair[1]+' 渲染器，源码保留如下，可导出后用对应工具渲染。</div>'
      +'<pre>'+escHtml(code)+'</pre></div>';
    el.querySelector('.diagram-card').appendChild(tools([
      ['导出源码', function(){ download('diagram.'+pair[0]+'.txt', code); }],
      ['复制源码', function(){ if(navigator.clipboard) navigator.clipboard.writeText(code); }]
    ]));
    el.ondblclick=function(){
      var t=prompt(pair[1]+' 源码', el.dataset.code);
      if(t!==null){el.dataset.code=t; location.reload();}
    };
  });
});

/* ---------- 保存：源码在 data-tex/data-code，工具按钮不进导出文件 ---------- */
function save(){
  var clone=document.documentElement.cloneNode(true);
  clone.querySelectorAll('.diagram-tools').forEach(function(n){n.remove();});
  var cb=clone.querySelector('body'); if(cb) cb.removeAttribute('data-render-done');
  var html='<!DOCTYPE html>\n'+clone.outerHTML;
  if(window.ipc&&window.ipc.postMessage){window.ipc.postMessage(JSON.stringify({type:'save-html',html:html}));return;}
  if(window.__readerSave){window.__readerSave(html);return;}
  download('edited.html', html, 'text/html;charset=utf-8');
}
document.addEventListener('keydown',function(e){
  if((e.ctrlKey||e.metaKey)&&e.key==='s'){e.preventDefault();save();}
});

Promise.all(mermaidJobs).then(function(){
  document.body.dataset.renderDone='1';
  var hint=document.getElementById('hint');
  if(hint) hint.textContent='逐字编辑 · 双击公式/图表改源码 · 公式 '+stats.math
    +' · Mermaid '+stats.mermaid+' · PlantUML '+stats.plantuml;
});
</script></body></html>"#;

/// 把页面与本地资源写到目录，返回页面路径。资源相对引用，离线可用。
/// 这是显式导出（--web-export 用户指定目录），允许覆盖已有导出。
pub fn write_editor(doc: &Document, title: &str, dir: &Path) -> std::io::Result<PathBuf> {
    write_editor_inner(doc, title, dir, false)
}

fn write_file(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true);
    if private {
        // 私有目录内仍用 create_new：预埋同名文件/符号链接时拒绝跟随写入
        opts.create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
    } else {
        opts.create(true).truncate(true);
    }
    opts.open(path)?.write_all(bytes)
}

fn write_editor_inner(
    doc: &Document,
    title: &str,
    dir: &Path,
    private: bool,
) -> std::io::Result<PathBuf> {
    let assets = dir.join("assets");
    let fonts = assets.join("fonts");
    if private {
        create_private_dir(&assets)?;
        create_private_dir(&fonts)?;
    } else {
        std::fs::create_dir_all(&fonts)?;
    }
    write_file(&assets.join("katex.min.js"), KATEX_JS, private)?;
    write_file(&assets.join("katex.min.css"), KATEX_CSS, private)?;
    write_file(&assets.join("mhchem.min.js"), MHCHEM_JS, private)?;
    write_file(&assets.join("mermaid.min.js"), MERMAID_JS, private)?;
    write_file(
        &assets.join("plantuml-encoder.js"),
        PLANTUML_ENCODER_JS,
        private,
    )?;
    write_file(&assets.join("LICENSE-katex.txt"), LICENSE_KATEX, private)?;
    write_file(
        &assets.join("LICENSE-mermaid.txt"),
        LICENSE_MERMAID,
        private,
    )?;
    for (name, bytes) in FONTS {
        write_file(&fonts.join(name), bytes, private)?;
    }
    let page = dir.join("index.html");
    write_file(&page, editor_page(doc, title).as_bytes(), private)?;
    Ok(page)
}

/// 建一个仅本人可访问的目录（Unix 0700）。已存在（含符号链接）则报错，不跟随。
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn random_u128() -> u128 {
    // 优先系统随机源；不可用时退化为时间+pid+进程随机种子哈希（目录名仍不可预测到可预埋）
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut buf = [0u8; 16];
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            if f.read_exact(&mut buf).is_ok() {
                return u128::from_le_bytes(buf);
            }
        }
    }
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    ((RandomState::new().hash_one((nanos, std::process::id())) as u128) << 64)
        | (nanos as u64 as u128)
}

/// 在 base 下建独立随机私有目录：候选名已被占用（哪怕是符号链接）就换下一个，
/// 绝不在固定可预测路径上写文档（防他人预埋 symlink 劫持写入/读走内容）。
fn create_unique_private_dir_in(
    mut candidates: impl Iterator<Item = PathBuf>,
) -> std::io::Result<PathBuf> {
    for cand in candidates.by_ref().take(64) {
        match create_private_dir(&cand) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "无法创建独立临时目录",
    ))
}

fn create_unique_private_dir() -> std::io::Result<PathBuf> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    create_unique_private_dir_in(std::iter::repeat_with(move || {
        base.join(format!("marktext-reader-web-{pid}-{:032x}", random_u128()))
    }))
}

/// 上一次 open_editor 的私有目录：浏览器异步打开不能立即删，
/// 下一次打开时清理上一份，避免文档长期留在临时目录。
static LAST_EDITOR_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn cleanup_previous_editor_dir(new_dir: &Path) {
    if let Ok(mut last) = LAST_EDITOR_DIR.lock() {
        if let Some(old) = last.replace(new_dir.to_path_buf()) {
            // 只删我们自己建的随机目录（名字前缀校验），不误删其他路径
            let ours = old
                .file_name()
                .map(|n| n.to_string_lossy().starts_with("marktext-reader-web-"))
                .unwrap_or(false);
            if ours && old != new_dir {
                let _ = std::fs::remove_dir_all(&old);
            }
        }
    }
}

/// 写到独立随机私有临时目录（0700，文件 0600）并用系统浏览器/WebView 宿主打开。
pub fn open_editor(doc: &Document, title: &str) -> std::io::Result<PathBuf> {
    let dir = create_unique_private_dir()?;
    let page = match write_editor_inner(doc, title, &dir, true) {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
    };
    cleanup_previous_editor_dir(&dir);
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(target_os = "windows")]
    let opener = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let opener = "xdg-open";
    let _ = std::process::Command::new(opener).arg(&page).spawn();
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "# 标题\n\n公式 $\\frac{a}{b}$ 与 $\\ce{Zn^2+ <=> Zn(OH)2}$\n\n$$\nE=mc^2\n$$\n\n```mermaid\nsequenceDiagram\nA->>B: hi\n```\n\n```plantuml\n@startuml\nA -> B: hi\n@enduml\n```\n\n```vega-lite\n{\"mark\":\"bar\"}\n```\n";

    #[test]
    fn page_has_true_render_and_cursor_editing() {
        let doc = reader_core::parse(SRC);
        let page = editor_page(&doc, "t");
        for needle in [
            "contenteditable=\"true\"",
            "assets/katex.min.js",
            "assets/mhchem.min.js",
            "assets/mermaid.min.js",
            "assets/plantuml-encoder.js",
            "katex.render",
            "throwOnError:true",
            "mermaid.render",
            "securityLevel:'strict'",
            "class=\"math\"",
            "class=\"mermaid\"",
            "class=\"plantuml\"",
            "class=\"vega-lite\"",
            "PlantumlEncoder.url",
            "导出 .puml",
            "dataset.tex",
            "dataset.code",
        ] {
            assert!(page.contains(needle), "missing {needle}");
        }
        // 默认不得擅自把 PlantUML 源码发往在线服务器：仅显式按钮引用在线地址
        assert_eq!(
            page.matches("plantuml.com").count(),
            3,
            "在线地址只应出现在常量/按钮/提示中"
        );
    }

    #[test]
    fn write_editor_writes_all_assets() {
        let doc = reader_core::parse(SRC);
        let dir = std::env::temp_dir().join("marktext-reader-web-test");
        let _ = std::fs::remove_dir_all(&dir);
        let page = write_editor(&doc, "t", &dir).unwrap();
        assert!(page.exists());
        for name in [
            "katex.min.js",
            "katex.min.css",
            "mhchem.min.js",
            "mermaid.min.js",
            "plantuml-encoder.js",
            "LICENSE-katex.txt",
            "LICENSE-mermaid.txt",
            "fonts/KaTeX_Main-Regular.woff2",
        ] {
            let p = dir.join("assets").join(name);
            assert!(
                std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0) > 0,
                "missing {name}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_temp_dir_is_unique_and_not_fixed() {
        // BUG06: 曾用固定 temp/marktext-reader-web，可预埋 symlink/他人可读
        let a = create_unique_private_dir().unwrap();
        let b = create_unique_private_dir().unwrap();
        assert_ne!(a, b);
        assert_ne!(a.file_name().unwrap(), "marktext-reader-web");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for d in [&a, &b] {
                let mode = std::fs::metadata(d).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700, "{d:?}");
            }
        }
        // 私有写：文件 0600，资源齐全
        let doc = reader_core::parse(SRC);
        let page = write_editor_inner(&doc, "t", &a, true).unwrap();
        assert!(page.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&page).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let mode = std::fs::metadata(a.join("assets"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700);
        }
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[cfg(unix)]
    #[test]
    fn private_temp_dir_skips_preplanted_symlink() {
        let base = create_unique_private_dir().unwrap();
        let victim = base.join("victim");
        std::fs::create_dir(&victim).unwrap();
        let planted = base.join("marktext-reader-web-planted");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        let fallback = base.join("marktext-reader-web-fallback");
        let got =
            create_unique_private_dir_in([planted.clone(), fallback.clone()].into_iter()).unwrap();
        assert_eq!(got, fallback);
        // 受害目录未被写入，符号链接原样
        assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 0);
        assert!(std::fs::symlink_metadata(&planted)
            .unwrap()
            .file_type()
            .is_symlink());
        let _ = std::fs::remove_dir_all(&base);
    }
}
