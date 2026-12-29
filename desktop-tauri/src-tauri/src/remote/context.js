// 此脚本只注入软件自己的桌面页面。凭证不进入地址栏或 Web Storage。
const params = new URLSearchParams(location.search);
const target = __AGENT2API_REMOTE__ ? Object.freeze({
  connection: params.get('connection') || 'missing', id: params.get('server') || '',
  base: params.get('base') || '', name: params.get('name') || '',
  entryPath: params.get('entry') || '',
}) : null;
// 老页面中的原始管理请求也要携带创建这个页面时的目标，绝不在重试时重新选择服务器。
window.wbServerConnection = target?.connection;
if (target) {
  // 登录、账号选择、助手会话、日志游标和侧栏布局不能沿用另一台服务器的缓存。
  // 只共享与服务器无关的界面偏好；不改变原来的本机存储键。
  const prefix = `remote:${target.id}:${encodeURIComponent(target.base)}:`;
  const common = new Set(['workbuddy-desktop-theme', 'workbuddy-desktop-zoom', 'workbuddy-desktop-locale', 'agent2api.locale', 'workbuddy-desktop-chinese-units']);
  for (const property of ['localStorage', 'sessionStorage']) {
    const storage = window[property];
    const name = key => common.has(String(key)) ? String(key) : prefix + key;
    const keys = () => Object.keys(storage).filter(k => k.startsWith(prefix)).map(k => k.slice(prefix.length));
    Object.defineProperty(window, property, { configurable: true, value: {
      get length() { return keys().length; }, key: i => keys()[i] ?? null,
      getItem: k => storage.getItem(name(k)), setItem: (k,v) => storage.setItem(name(k),String(v)),
      removeItem: k => storage.removeItem(name(k)), clear: () => keys().forEach(k => storage.removeItem(name(k))),
    }});
  }
}
