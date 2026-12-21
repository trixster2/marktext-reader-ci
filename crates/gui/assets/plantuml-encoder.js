/* PlantUML URL 编码器（自研实现，MIT）。
 * 与原版 muya 使用的 plantuml-encoder 相同的线路格式：
 * 源码 UTF-8 -> raw DEFLATE -> PlantUML 专用 base64 字母表（0-9A-Za-z-_）。
 * 浏览器用 CompressionStream('deflate-raw')，不支持时退回 PlantUML
 * 服务器同样接受的 ~h 十六进制编码（更长，但零依赖、处处可用）。
 * 暴露 window.PlantumlEncoder；Node 下 module.exports 供测试。 */
(function (global) {
  'use strict';

  function enc6(b) {
    if (b < 10) return String.fromCharCode(48 + b);        // 0-9
    if (b < 36) return String.fromCharCode(55 + b);        // A-Z
    if (b < 62) return String.fromCharCode(61 + b);        // a-z
    return b === 62 ? '-' : '_';
  }

  function encode64(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i += 3) {
      var b1 = bytes[i];
      var b2 = i + 1 < bytes.length ? bytes[i + 1] : 0;
      var b3 = i + 2 < bytes.length ? bytes[i + 2] : 0;
      out += enc6(b1 >> 2)
        + enc6(((b1 & 3) << 4) | (b2 >> 4))
        + enc6(((b2 & 15) << 2) | (b3 >> 6))
        + enc6(b3 & 63);
    }
    return out;
  }

  function utf8(text) {
    return new TextEncoder().encode(text);
  }

  /* ~h 十六进制编码：PlantUML 服务器原生支持，无需压缩。 */
  function encodeHex(text) {
    var bytes = utf8(text), out = '~h';
    for (var i = 0; i < bytes.length; i++) {
      out += bytes[i].toString(16).padStart(2, '0');
    }
    return out;
  }

  async function deflateRaw(bytes) {
    var stream = new Blob([bytes]).stream()
      .pipeThrough(new CompressionStream('deflate-raw'));
    return new Uint8Array(await new Response(stream).arrayBuffer());
  }

  /* 主编码：deflate + 专用字母表；环境不支持 CompressionStream 时用 hex。 */
  async function encode(text) {
    if (typeof CompressionStream === 'function' && typeof Blob === 'function'
        && Blob.prototype.stream) {
      try {
        return encode64(await deflateRaw(utf8(text)));
      } catch (e) { /* 落到 hex 兜底 */ }
    }
    return encodeHex(text);
  }

  /* 与原版 Diagram.parse 一致：{server}/{svg|png}/{encoded}，server 去尾斜杠。 */
  async function url(server, text, format) {
    var base = String(server || '').replace(/\/+$/, '');
    return base + '/' + (format || 'svg') + '/' + (await encode(text));
  }

  var api = { encode: encode, encodeHex: encodeHex, encode64: encode64, url: url };
  if (typeof module === 'object' && module.exports) module.exports = api;
  global.PlantumlEncoder = api;
})(typeof self !== 'undefined' ? self : this);
