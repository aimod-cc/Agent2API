// 网页的 ReadableStream 拉一块才从远端读一块；切页、停止对话和取消图片下载都会关闭原请求。
const streams = new Set();
api.remoteFetch = async (path, options, refresh = false) => {
  const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join('');
  const signal = options.signal;
  const aborted = () => new DOMException('请求已取消', 'AbortError');
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    signal?.removeEventListener('abort', close);
    streams.delete(close);
    void invoke('remote_stream_close', { id }).catch(() => {});
  };
  if (signal?.aborted) throw aborted();
  streams.add(close);
  signal?.addEventListener('abort', close, { once: true });
  try {
    const meta = await invoke('remote_stream_open', { id, path, method: options.method, body: options.body, apiKey: options.apiKey, refresh });
    if (closed) throw aborted();
    const empty = meta.status === 204 || meta.status === 205 || meta.status === 304;
    const body = empty ? null : new ReadableStream({
      async pull(controller) {
        try {
          if (closed) throw aborted();
          const bytes = new Uint8Array(await invoke('remote_stream_read', { id }));
          if (closed) throw aborted();
          if (bytes.length) controller.enqueue(bytes);
          else { close(); controller.close(); }
        } catch (error) { close(); controller.error(signal?.aborted ? aborted() : error); }
      },
      cancel: close,
    });
    if (empty) close();
    return new Response(body, { status: meta.status, headers: { 'Content-Type': meta.type } });
  } catch (error) { close(); throw signal?.aborted ? aborted() : error; }
};
window.addEventListener('pagehide', () => { for (const close of streams) close(); });
