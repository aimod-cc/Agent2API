/* Agent2API · 模型管理 / 网关 Key / 请求日志 / 签到记录，以及「获取模型」弹窗
   两张表的列宽拖动与持久化 */
/* global wbApp */

/**
 * 表头右缘的把手：拖它改列宽，双击还原这一列，宽度存 localStorage。
 *
 * ── 为什么另起一份，不并进 accounts-columns.js ──────────────────
 * 账号表的列宽是一组写死的像素预算（九个定宽列 + 账号列吃剩余），拖宽之后整张表
 * 横向滚动。这里三张表的默认列宽是**相对**的（CSS 给百分数 / fr）：拖动只把被拖
 * 的那一列钉成像素，其余列保持原样 —— 没拖过的弹性列按权重分掉剩下的宽度，装不
 * 下就整张表横向滚动。列宽是绝对量：我调的是这一列，别的列不该跟着动。
 *
 * ── 别把拖动写成「重新分配」（踩过）──────────────────────────
 * 曾经让其余列在被拖列变宽时按比例让位，好把总宽维持在容器内。结果拖宽一列就得
 * 从别处扣：拖前面的列后面的变窄、拖后面的列前面的变窄，两边互相牵制，**永远
 * 拖不宽**。要滚动就让它滚，比互相挤压好解释得多。
 *
 * ── 拖动一律可以拖出容器（本次统一）────────────────────────────
 * 上面那条「不一定成立」原先只落在 grid 模式上：table 模式另有一套上限，算的是
 * 「其余列各按 56px 下限占掉之后还剩多少」——于是拖宽一列时旁边的列一起变窄、
 * 表格总宽纹丝不动、也就永远没有横向滚动条。用户看到的观感是**这张表拖不动**
 * （模型管理与请求日志的行为不一致，正是这次要修的东西）。现在两种模式同一套：
 *   · 上限只做防呆：两倍可用宽度（再宽就该换窗口了），拖动不再被容器卡住；
 *   · table 模式把「固定列 + 其余列各 56px」写成表格的 min-width，其余列让到
 *     下限就不再让，多出来的部分交给容器的横向滚动条 —— 列不会被压成 0 宽
 *     （实测：不写 min-width 时其余列会被压成 0，表头直接消失）。
 *   grid 模式不需要这一步：行宽下限由渲染方算好写在 --req-row-min 上
 *   （见 page-requests.css 的 #req-list）。
 *
 * ── 实测过的三条事实（Chrome，table-layout: fixed）──────────────
 * · 全是 px 且总和小于容器 → 浏览器按原比例放大填满，不会留空；
 * · px 与 % 混用 → % 列按权重吃掉**剩余**宽度（px 列先扣掉）；
 * · 表格 min-width 大于容器时，% 列按「min-width − px 列之和」的权重分，
 *   整张表溢出容器 → 横向滚动，且各列都还看得见。
 *
 * ── 两种表格形态 ──────────────────────────────────────────────
 * · table 模式（模型管理 / 网关 Key）：<table> + <colgroup>，宽度写回 <col>。
 *   没拖过的列不带 inline style，继续走 CSS 的百分数 —— 与拖动前完全一致。
 * · grid 模式（请求日志）：整张表是 display: grid，行由渲染方整体重绘。
 *   轨道列表写成**容器上的 CSS 变量**（--req-cols），靠继承作用到每一行 ——
 *   重绘出来的新行自动拿到同一套轨道，渲染方一行都不用改。
 *
 * ── 把手的定位与末列 ──────────────────────────────────────────
 * 把手按 right: -4px 定位（让竖线正好压住列边界），钉在表格最右缘会顶出一条
 * 横向滚动条（实测 scrollWidth 比 clientWidth 大 4px），所以末列改用
 * `.col-grip-end`（right: 0，往内让 4px）。早先的做法是「末列干脆不给把手」，
 * 代价是模型管理 / 网关 Key 的最后一列拖不了 —— 与请求日志（末列有容器内边距、
 * 照常给把手）又不一致，现在统一成「末列也有把手，只是往里挪」。
 *
 * ── 自动接入（本次新增）───────────────────────────────────────
 * 注册时 root 还不存在（React 岛还没提交首帧、弹窗还没打开）不再是「必须由渲染方
 * 补一次 repaint()」：register 会挂一个「等它出现」的观察者，root 一出现就自己
 * 完成 恢复列宽 / 补把手 / 绑事件。渲染方那侧的 repaint 调用保留即可（幂等），
 * 但不再是非做不可的事 —— 漏调一次就整张表拖不动的坑，到此为止。
 *
 * 默认宽度在两处：CSS 里的 width / grid-template-columns（没拖过的列走它）与下面
 * TABLES 里各列的 track（拖动时整条轨道列表以它为底）。改默认列宽时两处要同步。
 */
(() => {
  const STORE_PREFIX = 'agent2api-col-widths:';

  /** 拖动的下限：再窄就该点不准里面的控件了（与账号表同一个值） */
  const MIN_WIDTH = 56;

  /** 默认轨道写成纯像素的才算「钉死」；fr / % 这类会跟着容器变的都不算 */
  const FIXED_TRACK = /^(\d+(?:\.\d+)?)px$/;

  const GRIP_CLASS = 'col-grip';
  /** 末列的把手（往内让 4px，见模块头的「把手的定位与末列」） */
  const GRIP_END_CLASS = 'col-grip-end';
  const gripHtml = end => `<span class="${GRIP_CLASS}${end ? ` ${GRIP_END_CLASS}` : ''}" title="${wbI18n.t('拖动调整列宽（双击还原）')}"></span>`;

  /**
   * 六张表的登记：columns 的顺序就是列顺序。
   *
   * · table 模式：只给 key，靠表头与 <col> 上的 data-col 属性定位（不依赖列序，
   *   以后在中间插一列不会让旧数据错位）。
   * · grid 模式：给表头单元格的选择器 sel 与默认轨道 track（与 page-requests.css
   *   的 grid-template-columns 一一对应），varName 是写到容器上的变量名。
   * · 「获取模型」弹窗的两张表是**动态表**：注册时元素还不存在（弹窗未开），
   *   恢复 / 补把手 / 绑定等它出现后由 awaitRoot 自己完成（见下），弹窗每次重建
   *   表头后的 repaint 也算一路（幂等）。
   *
   * ── columnsOf：列设置与列宽的同源 ─────────────────────────────
   * 五张表都接了列设置（能藏列、能换顺序），而列宽这一层有多处要按**当前可见列**
   * 算：覆盖值落到哪个 <col>、轨道列表有几条、末列的把手该不该往里挪。各自的
   * columnsOf 从那张表的渲染模块取可见列，再用本登记的列对象对齐 —— 本登记是
   * 列宽（track / 默认宽度）的权威，列设置那头只管显隐与顺序，两者同一个答案。
   * 取不到（脚本未加载、表格还没就绪）就退回全部列，行为与接入前一致。
   */
  const visibleColumnsOf = read => function columnsOf() {
    const visible = read();
    if (!Array.isArray(visible)) return this.columns;
    const byKey = new Map(this.columns.map(column => [column.key, column]));
    return visible.map(column => byKey.get(column.key)).filter(Boolean);
  };

  const TABLES = [
    {
      id: 'models',
      mode: 'table',
      root: '.page[data-page="gateway"] table.models-table',
      // 递增 storeVersion 自动清掉旧版卡死的本地列宽缓存（旧版 7 列合计 1002px，升级后会直接盖住「模型映射」）。
      storeVersion: 2,
      // 与 models-panel-state.ts 的 COLUMNS、models-page.tsx 的 <colgroup> 顺序一致（共 10 列，含「行为指纹」）。
      // minWidth 是未拖动列在其余列被拖宽时的自动防挤压下限（默认 7 列合计 868px，可在常见桌面窗宽下完整展示
      // 「模型映射」而不被右侧固定操作列遮挡）；dragMinWidth 是用户主动拖窄该列时的最小像素限制（未填则走 56px）。
      columns: [
        { key: 'check', minWidth: 38, fixedWidth: 38, dragMinWidth: 38 },
        { key: 'model', minWidth: 136 },
        { key: 'fingerprint', minWidth: 84 },
        { key: 'rate', minWidth: 64 },
        { key: 'pricing', minWidth: 94 },
        { key: 'visibility', minWidth: 66 },
        { key: 'source', minWidth: 62 },
        { key: 'spec', minWidth: 112 },
        { key: 'alias', minWidth: 256 },
        { key: 'act', minWidth: 148, fixedWidth: 148, dragMinWidth: 148 },
      ],
      columnsOf: visibleColumnsOf(() => window.wbModelsPanel?.visibleColumns?.()),
    },
    {
      id: 'keys',
      mode: 'table',
      root: 'table.keys-table',
      columns: ['name', 'key', 'concurrency', 'usage', 'time', 'state', 'act'].map(key => ({ key })),
      columnsOf: visibleColumnsOf(() => window.wbKeysPanel?.visibleColumns?.()),
    },
    // 代理池（islands/proxies-page.tsx）：默认列宽写在 <col> 的类上（Tailwind 的
    // w-[196px] 那组，见 proxies-columns.ts 的 COL_CLASS），所以这里不需要 track。
    // root 用 .proxies-table 而不是 .models-table —— 那张表骨架被网关 Key / 模型
    // 管理共用，只按骨架选会一次绑上三张表。
    {
      id: 'proxies',
      mode: 'table',
      root: 'table.proxies-table',
      columns: [
        { key: 'pick', minWidth: 38 },
        { key: 'name', minWidth: 120 },
        { key: 'addr', minWidth: 160 },
        { key: 'usage', minWidth: 108 },
        { key: 'state', minWidth: 64 },
        { key: 'test', minWidth: 160 },
        { key: 'act', minWidth: 164 },
      ],
      columnsOf: visibleColumnsOf(() => window.wbProxiesPanel?.visibleColumns?.()),
    },
    {
      id: 'requests',
      mode: 'grid',
      root: '#req-list',
      head: '.req-head',
      varName: '--req-cols',
      /** 行宽下限的变量名（见 rowSpanOf）：行与表头靠它撑到内容宽，溢出那截才有背景 */
      spanVar: '--req-row-min',
      storeVersion: 7,
      columns: [
        { key: 'time', sel: '.req-time', track: '68px' },
        { key: 'process', sel: '.req-process', track: '118px' },
        { key: 'source', sel: '.req-source', track: 'minmax(92px, 0.78fr)' },
        { key: 'clientIp', sel: '.req-client-ip', track: '126px' },
        { key: 'target', sel: '.req-target', track: 'minmax(110px, 0.94fr)' },
        { key: 'model', sel: '.req-model', track: 'minmax(132px, 1.2fr)' },
        { key: 'id', sel: '.req-id', track: '120px' },
        { key: 'protocol', sel: '.req-protocol', track: 'minmax(138px, 1.32fr)' },
        { key: 'dur', sel: '.req-dur', track: '84px' },
        { key: 'speed', sel: '.req-speed', track: '86px' },
        { key: 'usage', sel: '.req-usage', track: '122px' },
        { key: 'billing', sel: '.req-billing', track: '62px' },
        { key: 'error', sel: '.req-error-cell', track: 'minmax(160px, 1.2fr)' },
        { key: 'detail', sel: '.req-detail', track: '58px' },
      ],
      /**
       * 当前该渲染哪些列、按什么顺序（见上面 visibleColumnsOf 的说明）。
       *
       * 只返回**可见**列：`track` 从本登记取（这里才是列宽的权威），
       * 列设置那头只管显隐与顺序。
       */
      columnsOf: visibleColumnsOf(() => window.wbRequestsPanel?.visibleColumns?.()),
    },
    {
      id: 'checkin-records',
      mode: 'table',
      root: '.page[data-page="checkin"] table.ck-records-table',
      columns: ['time', 'account', 'provider', 'source', 'outcome', 'detail'].map(key => ({ key })),
      columnsOf: visibleColumnsOf(() => window.wbCheckinRecords?.visibleColumns?.()),
    },
    // 「获取模型」弹窗的表（islands/models-fetch-modal.tsx 动态创建，关闭即移除）。
    // 两个形态各一张表、各存一份列宽：列集合不同（内置家七列 / 自定义家三列），
    // 混用一份覆盖值会让「拖过的 provider 列宽」串到自定义家去（那边没有这列）。
    // 初始化时表还不存在（弹窗未开）→ 这三个函数都按「找不到 root」空转，
    // 真正的恢复 / 补把手 / 绑定发生在弹窗每次渲染后的 repaint（见下）。
    {
      id: 'fetch-models',
      mode: 'table',
      root: '#fm-table-intl',
      // 末列 'op' 是逐行「获取 / 重新获取」那一列。必须登记：没登记的列不进
      // min-width 记账、也补不上把手 —— 别的列被拖宽之后它会被一起挤扁，连那颗
      // 按钮都放不下（登记了才有 56px 的兜底份额，见 tableMinWidthOf）。
      columns: ['provider', 'source', 'state', 'count', 'note', 'updated', 'op'].map(key => ({ key })),
    },
    {
      id: 'fetch-models-custom',
      mode: 'table',
      root: '#fm-table-custom',
      columns: [
        { key: 'pick', minWidth: 42 },
        { key: 'model', minWidth: 160 },
        { key: 'state', minWidth: 88 },
        { key: 'op', minWidth: 74 },
      ],
      columnsOf() {
        const root = document.querySelector(this.root);
        if (!root) return this.columns;
        return this.columns.filter(column => Boolean(root.querySelector(`th[data-col="${column.key}"]`)));
      },
    },
    // 自动维护「执行明细」弹窗的表（ui-shared/maintenance-details.tsx 动态创建，关闭即移除）。
    {
      id: 'maintenance-detail',
      mode: 'table',
      root: '#maintenance-detail-table',
      columns: [
        { key: 'target', minWidth: 130 },
        { key: 'scope', minWidth: 150 },
        { key: 'status', minWidth: 76 },
        { key: 'change', minWidth: 112 },
        { key: 'reason', minWidth: 200 },
        { key: 'action', minWidth: 96 },
      ],
    },
    // 系统日志（islands/logs-list.tsx）：grid 模式，与请求日志共用同一套拖动与横滚口径。
    {
      id: 'event-logs',
      mode: 'grid',
      root: '#log-list',
      head: '.event-log-head',
      varName: '--log-cols',
      spanVar: '--log-row-min',
      columns: [
        { key: 'time', sel: '.event-log-col-time', track: '140px' },
        { key: 'level', sel: '.event-log-col-level', track: '56px' },
        { key: 'source', sel: '.event-log-col-source', track: 'minmax(110px, 180px)' },
        { key: 'message', sel: '.event-log-col-message', track: 'minmax(240px, 1fr)' },
        { key: 'count', sel: '.event-log-col-count', track: '56px' },
        { key: 'act', sel: '.event-log-col-act', track: '64px' },
      ],
    },
    // 自动维护「执行记录」主表（ui-shared/maintenance-records.tsx）。
    {
      id: 'maintenance-history',
      mode: 'table',
      root: '#maintenance-history-table',
      columns: [
        { key: 'time', minWidth: 132 },
        { key: 'task', minWidth: 108 },
        { key: 'source', minWidth: 78 },
        { key: 'status', minWidth: 84 },
        { key: 'summary', minWidth: 168 },
        { key: 'duration', minWidth: 68 },
        { key: 'action', minWidth: 84 },
      ],
    },
    // 定时任务列表（islands/scheduled-jobs-page.tsx）。
    {
      id: 'scheduled-jobs',
      mode: 'table',
      root: '#scheduled-jobs-table',
      columns: [
        { key: 'job', minWidth: 180 },
        { key: 'schedule', minWidth: 120 },
        { key: 'proxy', minWidth: 136 },
        { key: 'lastRun', minWidth: 124 },
        { key: 'enabled', minWidth: 60 },
        { key: 'actions', minWidth: 168 },
      ],
    },
    // MCP & Skills 工具服务表（islands/tools-page.tsx，桌面端多 1 列「本机接入」）。
    {
      id: 'tools-services',
      mode: 'table',
      root: '#tools-services-table',
      columns: [
        { key: 'name', minWidth: 180 },
        { key: 'protocol', minWidth: 112 },
        { key: 'status', minWidth: 96 },
        { key: 'count', minWidth: 68 },
        { key: 'version', minWidth: 72 },
        { key: 'endpoint', minWidth: 140 },
        { key: 'actions', minWidth: 84 },
        { key: 'install', minWidth: 108 },
      ],
      columnsOf() {
        const root = document.querySelector(this.root);
        if (!root) return this.columns;
        return this.columns.filter(column => Boolean(root.querySelector(`th[data-col="${column.key}"]`)));
      },
    },
  ];

  // ─── 覆盖值（内存 + localStorage）─────────────

  /** 每张表的覆盖值：列 key → 像素宽（没拖过的列没有键） */
  const states = new Map();

  /** 用户主动拖窄与恢复持久化列宽时允许的最小宽度（固定按钮列保底不破，普通列可压到 56px） */
  function dragMinWidthOf(column) {
    if (column.dragMinWidth !== undefined) return column.dragMinWidth;
    if (column.fixedWidth) return Math.min(column.fixedWidth, column.minWidth ?? column.fixedWidth);
    return MIN_WIDTH;
  }

  function stateOf(table) {
    const cached = states.get(table.id);
    if (cached) return cached;
    const overrides = {};
    try {
      const raw = JSON.parse(localStorage.getItem(STORE_PREFIX + table.id) || '{}');
      const versionMatch = !table.storeVersion || (raw && Number(raw._v) === table.storeVersion);
      if (versionMatch) {
        for (const [key, value] of Object.entries(raw || {})) {
          if (key === '_v') continue;
          const width = Number(value);
          const column = table.columns.find(item => item.key === key);
          if (!column || !Number.isFinite(width)) continue;
          const floor = dragMinWidthOf(column);
          if (width >= Math.min(MIN_WIDTH, floor)) {
            overrides[key] = Math.max(Math.round(width), floor);
          }
        }
      }
    } catch { /* 存坏了就当没拖过：默认列宽照样能用 */ }
    const state = { overrides };
    states.set(table.id, state);
    return state;
  }

  function persist(table) {
    try {
      const payload = { ...stateOf(table).overrides };
      if (table.storeVersion) payload._v = table.storeVersion;
      localStorage.setItem(STORE_PREFIX + table.id, JSON.stringify(payload));
    } catch { /* 隐私模式等存不了就算了：本次会话内仍然生效 */ }
  }

  // ─── 定位与落笔 ──────────────────────────────

  const rootOf = table => document.querySelector(table.root);

  /** 表头单元格：量宽度、插把手都用它（table 模式是 <th>，grid 模式是表头里的那格） */
  function headCellOf(table, root, column) {
    if (table.mode === 'table') return root.querySelector(`th[data-col="${column.key}"]`);
    return root.querySelector(`${table.head} > ${column.sel}`);
  }

  /** 可供各列排布的宽度：表格模式取表格自身，网格模式取**列表容器**的可视宽 */
  function trackSpace(table, root) {
    if (table.mode === 'table') return root.getBoundingClientRect().width;
    const head = root.querySelector(table.head);
    if (!head) return root.getBoundingClientRect().width;
    const style = getComputedStyle(head);
    // 列间距不参与分列，必须扣掉：算漏了就会拖出一条横向滚动条。
    // 缝隙数是**当前可见列**减一（藏列之后轨道也跟着少，见 activeColumns）。
    const gap = (parseFloat(style.columnGap) || 0) * Math.max(0, activeColumns(table).length - 1);
    // 量列表容器而不是表头自身：表头在溢出时会被 --req-row-min 撑到内容宽
    // （见 page-requests.css 的 #req-list），拿它的 clientWidth 会把溢出那一截
    // 也算成「可用宽度」，上限跟着虚高。容器是滚动容器，clientWidth 只含可视区。
    return root.clientWidth
      - (parseFloat(style.paddingLeft) || 0)
      - (parseFloat(style.paddingRight) || 0)
      - gap;
  }

  /**
   * 一张表**当前该渲染哪些列**（顺序即渲染顺序）。
   *
   * 列设置（table-col-settings.js）可以藏列、换顺序，所以「列宽」这一层也必须
   * 跟着变 —— grid 模式的轨道列表是逐列拼出来的，条数与顺序一旦与渲染出的
   * 格子对不上，整行会错位（第一格吃掉第二格的宽度）。
   * 表自己在 spec 里给 `columnsOf`（返回可见列及其 track）；没给就是全部列，
   * 也就是「没有接入列设置」的那些表。
   */
  const activeColumns = table => (table.columnsOf ? table.columnsOf() : table.columns);

  /** 把当前覆盖值落到 DOM 上（恢复、拖动中、还原都走它） */
  function paint(table) {
    const root = rootOf(table);
    if (!root) return;
    const { overrides } = stateOf(table);

    if (table.mode === 'table') {
      const columns = activeColumns(table);
      const hasOverride = columns.some(column => overrides[column.key]);
      if (!hasOverride) {
        for (const column of columns) {
          const col = root.querySelector(`col[data-col="${column.key}"]`);
          if (col) col.style.removeProperty('width');
        }
        root.style.removeProperty('width');
        root.style.minWidth = tableMinWidthOf(table, columns) + 'px';
        return;
      }

      // 只要存在已拖动覆盖的列，就为所有可见列显式计算像素宽度：
      //   · 被拖列严格按覆盖值；
      //   · 固定像素列（fixedWidth）保持固定宽度；
      //   · 其余列至少守住各自登记的 minWidth，容器尚有富余宽度时按 minWidth 权重分配，
      //     空间不足时同步撑大表格总宽并触发横向滚动，避免未拖动列被压到 minWidth 以下。
      const containerWidth = root.parentElement?.clientWidth || 0;
      const widths = new Map();
      const flexCols = [];
      let floorSum = 0;
      let flexWeightSum = 0;

      for (const column of columns) {
        if (overrides[column.key]) {
          const w = Math.round(overrides[column.key]);
          widths.set(column.key, w);
          floorSum += w;
        } else if (column.fixedWidth) {
          const w = Math.round(column.fixedWidth);
          widths.set(column.key, w);
          floorSum += w;
        } else {
          const floor = Math.round(Math.max(column.minWidth ?? MIN_WIDTH, fixedPxOf(table, column)));
          widths.set(column.key, floor);
          floorSum += floor;
          flexCols.push({ column, floor });
          flexWeightSum += floor;
        }
      }

      let totalWidth = floorSum;
      const extra = containerWidth > floorSum ? containerWidth - floorSum : 0;
      if (extra > 0 && flexCols.length > 0 && flexWeightSum > 0) {
        let distributed = 0;
        flexCols.forEach(({ column, floor }, idx) => {
          const share = idx === flexCols.length - 1
            ? extra - distributed
            : Math.floor((extra * floor) / flexWeightSum);
          distributed += share;
          widths.set(column.key, floor + share);
        });
        totalWidth = floorSum + distributed;
      } else if (extra > 0 && columns.length > 0) {
        // 所有可见列都有覆盖值且合计仍小于容器宽度时，把富余宽度交给右侧兜底列吸收，
        // 避免表格整体缩窄后在右侧露出空白、让固定操作列脱离容器右边缘：
        //   · 优先选最近被拖动列右侧最靠右的非固定列（如拖窄「上游模型」时由「模型映射」补宽）；
        //   · 若拖的是最右非固定列本身，交由末列吸收，拖动中与松手后均不回弹。
        const anchorKey = table.lastDraggedKey || '';
        const dragIdx = anchorKey
          ? columns.findIndex(column => column.key === anchorKey)
          : -1;
        let filler = null;
        if (dragIdx >= 0) {
          for (let i = columns.length - 1; i > dragIdx; i--) {
            if (!columns[i].fixedWidth) { filler = columns[i]; break; }
          }
          if (!filler) filler = columns[columns.length - 1];
        } else {
          for (let i = columns.length - 1; i >= 0; i--) {
            if (!columns[i].fixedWidth) { filler = columns[i]; break; }
          }
          if (!filler) filler = columns[columns.length - 1];
        }
        widths.set(filler.key, (widths.get(filler.key) || 0) + extra);
        totalWidth = floorSum + extra;
      }

      for (const column of columns) {
        const col = root.querySelector(`col[data-col="${column.key}"]`);
        if (!col) continue;
        col.style.width = `${widths.get(column.key)}px`;
      }
      root.style.minWidth = `${totalWidth}px`;
      root.style.width = `${totalWidth}px`;
      return;
    }

    // grid 模式：整条轨道列表写到容器上，行由继承拿到。
    //
    // 写出的条件有两个，**缺一不可**：
    //   · 有拖过的列 → 用户宽度得有人表达；
    //   · 当前可见列与登记的全集不同（藏了列 / 换了顺序）→ CSS 里那条写死的
    //     默认轨道（page-requests.css 的 9 条）是按**全集 + 原始顺序**排的，
    //     藏一列就少一格、换个顺序就对不上位置，不写变量的话格子数与轨道数
    //     对不上，整行错位（第一格吃掉第二格的宽度）。这一条以前漏了：
    //     藏列之后只要没拖过任何列宽，就退回 CSS 默认 —— 正是最容易踩到的路径
    //     （新用户第一次试列设置）。
    // 始终按当前可见列写出轨道变量，避免全部隐藏列开启且无覆盖值时错误回退到只含默认列的 CSS 轨道。
    const columns = activeColumns(table);
    if (columns.length > 0) {
      root.style.setProperty(table.varName, columns
        .map(column => (overrides[column.key] ? `${overrides[column.key]}px` : column.track))
        .join(' '));
    } else {
      root.style.removeProperty(table.varName);
    }
    // 行宽下限单独算，与「拖没拖过」无关：没拖过也可能溢出（默认轨道里的定宽列
    // 加起来就超了）。固定列占满容器时行与表头要跟着撑到内容宽，溢出那截才有
    // 背景与下边框 —— 否则横向滚动到右边，表头会缺一块、行的底色也只铺半截。
    if (table.spanVar) {
      root.style.setProperty(table.spanVar, rowSpanOf(table, root, columns) + 'px');
    }
  }

  /**
   * 表头里补把手，并把不该留的摘掉。
   *
   * 「哪一列在最后」跟着列设置走（末列的把手要换成往里挪的那一档，见模块头），
   * 所以每次列集合变化都要重新对一遍：藏列 / 换顺序之后，上一轮插下的把手会跟着
   * 它所在的 <th> 一起留着 —— 那一列可能已经不是末列（该换成普通把手）、也可能
   * 原本普通的那一列变成了末列。已有的不重复插，所以重绘后反复调用是安全的。
   */
  function paintGrips(table) {
    const root = rootOf(table);
    if (!root) return;
    const columns = activeColumns(table);
    const last = columns[columns.length - 1];

    for (const grip of [...root.querySelectorAll(`.${GRIP_CLASS}`)]) {
      const column = columnOfCell(table, root, grip.parentElement);
      // 认不出所属列（列表头被重绘过）→ 留着，由渲染方那边的重绘逻辑接管
      if (!column) continue;
      // 末列（仅 table 模式）的把手要往里挪：表格右缘顶一个 -4px 的把手会凭空
      // 多出 4px 横向溢出（见模块头）。普通列反过来要摘掉往里那一档。
      if (table.mode !== 'table') continue;
      const end = column === last;
      if (end !== grip.classList.contains(GRIP_END_CLASS)) grip.remove();
    }

    columns.forEach((column, index) => {
      const cell = headCellOf(table, root, column);
      if (!cell || cell.querySelector(`:scope > .${GRIP_CLASS}`)) return;
      cell.insertAdjacentHTML('beforeend', gripHtml(table.mode === 'table' && index === columns.length - 1));
    });
  }

  // ─── 拖动 ────────────────────────────────────

  /** 默认轨道里的最小像素值（含固定像素轨道及 minmax(Npx, …) 的下限） */
  const MINMAX_TRACK = /^minmax\(\s*(\d+(?:\.\d+)?)px\s*,/;
  function fixedPxOf(table, column) {
    if (table.mode !== 'grid') return 0;
    const track = column.track || '';
    const fixed = FIXED_TRACK.exec(track) || MINMAX_TRACK.exec(track);
    return fixed ? Math.round(parseFloat(fixed[1])) : 0;
  }

  /**
   * 表格的宽度下限（table 模式的 min-width，见 paint）：
   * 拖过的列按覆盖值，其余列各按「默认像素（若有）与 56px 里的大者」。
   *
   * 百分数列没有「固有最小宽度」这回事（CSS 里只有 25% 这种相对量），所以给它
   * 一个统一的 56px 兜底 —— 与 MIN_WIDTH 同一个语义：再窄就点不准里面的控件了。
   *
   * 注意这是**合计**下限，不是「每一列都不低于 56px」：多出来的宽度仍按各列的
   * 百分数权重分给它们（实测：25/7/8/48/12 的五列在 900px 的容器里，剩 224px 时
   * 7% 的那列拿到 30px）。与请求日志（grid 模式）的弹性列被压扁是同一种取舍 ——
   * 拖得极端时窄列会被压到只剩省略号，想让它恢复就把把手双击还原。
   */
  function tableMinWidthOf(table, columns) {
    const { overrides } = stateOf(table);
    let min = 0;
    for (const column of columns) {
      min += overrides[column.key] || Math.max(column.minWidth ?? MIN_WIDTH, fixedPxOf(table, column));
    }
    return Math.round(min);
  }

  /**
   * 一行至少要占多宽：把不会伸缩的列加起来（有覆盖值的 + 默认轨道写死像素的），
   * 再补上列间距与左右内边距。有弹性列吃剩余空间时它就是容器可视宽；弹性列被
   * 压到 0 之后才是这个值 —— 也就是表格真正溢出、该横向滚动的那一刻。
   *
   * 行与表头都拿它当 min-width。**不能**改用 CSS 的 max-content 顶这件事：那是
   * 按内容的固有宽度算的，同一列在表头（「用量」两个字）和数据行（两行读数）里
   * 会算出两个宽度，表头与数据直接错位；而且列被内容撑开就不再触发省略号。
   */
  function rowSpanOf(table, root, columns) {
    const { overrides } = stateOf(table);
    let fixed = 0;
    for (const column of columns) fixed += overrides[column.key] || fixedPxOf(table, column);
    const head = root.querySelector(table.head);
    const style = head ? getComputedStyle(head) : null;
    const gap = style ? (parseFloat(style.columnGap) || 0) * Math.max(0, columns.length - 1) : 0;
    const padding = style
      ? (parseFloat(style.paddingLeft) || 0) + (parseFloat(style.paddingRight) || 0)
      : 0;
    return Math.max(root.clientWidth, fixed + gap + padding);
  }

  /**
   * 被拖这一列的宽度上限。
   *
   * 两种模式**同一套**（本次统一，见模块头）：不设「容器宽度」这种硬墙 ——
   * 列宽是绝对量，拖多宽就多宽，装不下的部分交给整张表横向滚动。上限只做防呆，
   * 取两倍可用宽度（再宽就该拆列或者换窗口了）。
   *
   * table 模式原先算的是「其余列按各自的预留下限占掉之后还剩多少」，而不会伸缩的
   * 列本身就能把容器占满 —— 差值恒为负、上限退化成当前宽度，拖动整个失效
   * （模型管理页「拖不动」就是这一条；请求日志的「错误列拖不动」是同一个成因，
   * 那边先修过）。保留起见也记一句：那条路和上面「别写成重新分配」的教训是同一个。
   */
  function limitOf(table, total, key, startWidth) {
    return Math.max(MIN_WIDTH, Math.round(total * 2), Math.round(startWidth));
  }

  const clamp = (value, min, max) => Math.min(Math.max(value, min), max);

  /**
   * 落一次宽度：写内存 → 立即重画（拖动中每帧都调）。
   *
   * **只动被拖的那一列**，其余列一律保持各自宽度 —— 这是这张表本来就该有的语义：
   * 我调的是这一列，别的列不该跟着动；超出容器的部分交给整张表横向滚动（与账号表
   * 同一条取舍：表格不压缩列宽）。
   *
   * 曾经把它写成「重排」：拖动时按比例压缩其余列、把总宽维持在容器内。那样拖宽
   * 一列就得从别处扣，拖前面的列后面的变窄、拖后面的列前面的变窄，两边互相牵制，
   * 结果是**永远拖不宽**。列宽是绝对量，不是一份要按比例分完的预算。
   *
   * 弹性列（没拖过的 fr 列）仍由 CSS 按权重吃剩余空间：空间不足时它先被压到 0，
   * 那是它的本分，不算被挤窄。
   */
  function applyWidth(table, key, width) {
    stateOf(table).overrides[key] = Math.round(width);
    paint(table);
  }

  /** 命中的表头格属于哪一列（按**当前可见列**找，藏列后索引会变） */
  function columnOfCell(table, root, cell) {
    if (!cell) return null;
    return activeColumns(table).find(column => headCellOf(table, root, column) === cell) || null;
  }

  /**
   * 委托绑定：pointerdown 开拖、dblclick 还原。挂在表格/列表容器上一次即可，
   * 内部节点被重绘后监听仍然有效（委托到容器，不依赖具体节点）。
   *
   * 用指针事件 + setPointerCapture，而不是鼠标事件：**松手必须收得到**。
   * 鼠标事件只在窗口内派发 —— 指针拖出窗口（或拖到别的窗口 / 面板上）再松手，
   * 那次 mouseup 会被浏览器丢掉，拖动就永远不结束。此后鼠标一动列宽就跟着走，
   * 表现为「一按住列就自己往后拓宽」，且把手一直亮着。捕获之后事件直接回到
   * 把手，拖出窗口也收得到；再加两道兜底（buttons 为 0 立即收尾、窗口失焦收尾），
   * 任何情况下拖动都会结束。
   *
   * 全程按**列 key** 而不是索引定位：列设置能换顺序、能藏列，索引随时会变，
   * 而 key 是稳定的身份（宽度覆盖值也是按 key 存的，两处口径一致）。
   */
  function bind(table) {
    const root = rootOf(table);
    if (!root) return;
    // 动态表（弹窗里的表）每次打开都是新元素：同一个 root 不重复绑，
    // 换过 root（旧表已随弹窗移除）就重新绑一次 —— 监听挂在旧元素上，
    // 元素没了监听也跟着没了，不补绑的话拖动会在第二次打开后失效。
    if (table.boundRoot === root) return;
    table.boundRoot = root;

    root.addEventListener('pointerdown', event => {
      // 只接左键：右键/中键按下会弹菜单，不该顺手把拖动开起来
      if (event.button !== 0) return;
      const grip = event.target.closest?.(`.${GRIP_CLASS}`);
      // 委托挂在各自的表上，所以命中的把手一定在这张表里；columnOfCell 再确认它属于哪一列
      const column = columnOfCell(table, root, grip?.parentElement);
      if (!column) return;
      event.preventDefault();
      event.stopPropagation();

      const startX = event.clientX;
      const startWidth = grip.parentElement.getBoundingClientRect().width;
      const total = trackSpace(table, root);
      const limit = limitOf(table, total, column.key, startWidth);
      table.lastDraggedKey = column.key;
      grip.classList.add('active');
      document.body.classList.add('col-resizing');
      // 捕获失败（合成事件、老内核）不影响功能：全局监听那条路照旧
      try { grip.setPointerCapture(event.pointerId); } catch { /* 退回全局监听 */ }

      const move = moveEvent => {
        // 兜底一：没按住任何键就不是拖动（捕获失效时事件会漏到这里）
        if (moveEvent.buttons === 0) { up(); return; }
        // 用户主动向左拖窄某一列时允许压到 dragMinWidth（默认 56px），而不是卡死在自动分配的 minWidth；
        // 固定按钮列（如操作列）通过显式 dragMinWidth 保留按钮所需宽度，避免内容溢出。
        const minWidth = dragMinWidthOf(column);
        applyWidth(table, column.key, clamp(startWidth + moveEvent.clientX - startX, minWidth, limit));
      };
      const up = () => {
        grip.classList.remove('active');
        document.body.classList.remove('col-resizing');
        // 指针抬起时浏览器已自动释放捕获，这里再释放一次会抛 NotFoundError
        try { grip.releasePointerCapture(event.pointerId); } catch { /* 已自动释放 */ }
        window.removeEventListener('pointermove', move);
        window.removeEventListener('pointerup', up);
        window.removeEventListener('pointercancel', up);
        window.removeEventListener('blur', up);
        persist(table);
      };
      window.addEventListener('pointermove', move);
      window.addEventListener('pointerup', up);
      window.addEventListener('pointercancel', up);
      // 兜底二：拖到一半切窗口/切标签，收不到 pointerup 也要收尾
      window.addEventListener('blur', up);
    });

    root.addEventListener('dblclick', event => {
      const grip = event.target.closest?.(`.${GRIP_CLASS}`);
      if (!grip) return;
      const column = columnOfCell(table, root, grip.parentElement);
      if (!column) return;
      const { overrides } = stateOf(table);
      if (!overrides[column.key]) return;
      // 还原这一列：删掉覆盖值 → 它回到 CSS 的默认宽度，腾出的宽度由其余列按权重分掉
      delete overrides[column.key];
      persist(table);
      paint(table);
    });

    root.addEventListener('click', event => {
      if (event.target.closest?.(`.${GRIP_CLASS}`)) event.stopPropagation();
    });
  }

  /**
   * 观察一张表的 root：表头每次被重建（React 重渲染、列设置就地重排）都会把把手
   * 一起换掉，不看着点就再也补不回来；列宽覆盖值也要重新落到新的 <col> 上。
   *
   * 两种模式都装（原先只有 grid 模式）：table 模式的 tbody 会被整体重绘（换筛选、
   * 轮询刷新），childList 一动就补一遍，成本只是几次幂等的 style 写入。
   *
   * 观察者只对子节点变动触发；paint 写的是元素自身的 style 与 <col> 的 style，
   * 都不是 childList 变动，所以不存在自激循环。对已有把手直接跳过，重复调用安全。
   * 回调合并到下一帧：一次 React 提交会连着来几十条 mutation，合并后只重画一遍。
   */
  function watch(table) {
    if (typeof MutationObserver !== 'function') return;
    const root = rootOf(table);
    if (!root) return;
    if (table.watchedRoot === root) return;
    table.watchedRoot = root;
    let pending = false;
    new MutationObserver(() => {
      if (pending) return;
      pending = true;
      const flush = () => { pending = false; paint(table); paintGrips(table); };
      // rAF 在后台标签页不跑；没有它（或页面被挂起）时退回微任务，别漏掉这一轮
      if (typeof requestAnimationFrame === 'function') requestAnimationFrame(flush);
      else Promise.resolve().then(flush);
    }).observe(root, { childList: true, subtree: true });

    // 监听滚动容器尺寸变化（切页显示、侧栏/提供商栏折叠展开），及时按最新容器宽重算列宽
    if (table.mode === 'table' && typeof ResizeObserver === 'function' && root.parentElement) {
      let resizePending = false;
      let lastWidth = root.parentElement.clientWidth;
      new ResizeObserver(() => {
        const nextWidth = root.parentElement?.clientWidth || 0;
        if (nextWidth === lastWidth) return;
        lastWidth = nextWidth;
        if (resizePending) return;
        resizePending = true;
        const flush = () => { resizePending = false; paint(table); };
        if (typeof requestAnimationFrame === 'function') requestAnimationFrame(flush);
        else Promise.resolve().then(flush);
      }).observe(root.parentElement);
    }
  }

  /** 接入一张表：恢复列宽 → 补把手 → 绑事件 → 装上重绘观察者 */
  function attach(table) {
    bind(table);
    paint(table);
    paintGrips(table);
    watch(table);
  }

  // ─── 全站通用表格自动接管（未显式登记的所有 <Table>）─────────────

  const autoStates = new WeakMap();

  function autoHeaderCells(tableEl) {
    const rows = tableEl.querySelectorAll(':scope > thead > tr');
    if (rows.length !== 1) return null;
    const ths = [...rows[0].children].filter(node => node.tagName === 'TH');
    if (ths.length < 2) return null;
    if (ths.some(th => th.colSpan > 1 || th.rowSpan > 1)) return null;
    return ths;
  }

  function paintAutoGrips(tableEl) {
    const ths = autoHeaderCells(tableEl);
    if (!ths) return;
    ths.forEach((th, index) => {
      const isLast = index === ths.length - 1;
      const existing = th.querySelector(`:scope > .${GRIP_CLASS}`);
      if (existing) {
        if (isLast !== existing.classList.contains(GRIP_END_CLASS)) {
          existing.classList.toggle(GRIP_END_CLASS, isLast);
        }
        return;
      }
      if (getComputedStyle(th).position === 'static') th.style.position = 'relative';
      th.insertAdjacentHTML('beforeend', gripHtml(isLast));
    });
  }

  function autoColumnTargets(tableEl, ths) {
    const cols = [...tableEl.querySelectorAll(':scope > colgroup > col')];
    return cols.length === ths.length ? cols : ths;
  }

  function applyAutoWidths(tableEl, state) {
    const ths = autoHeaderCells(tableEl);
    if (!ths || ths.length !== state.widths.length) return;
    const targets = autoColumnTargets(tableEl, ths);
    let total = 0;
    targets.forEach((target, index) => {
      const width = Math.max(MIN_WIDTH, Math.round(state.widths[index]));
      target.style.width = `${width}px`;
      total += width;
    });
    tableEl.style.tableLayout = 'fixed';
    tableEl.style.minWidth = `${total}px`;
  }

  function resetAutoTable(tableEl, state) {
    const ths = autoHeaderCells(tableEl);
    if (ths) {
      const targets = autoColumnTargets(tableEl, ths);
      targets.forEach((target, index) => {
        const orig = state.origWidths[index];
        if (orig) target.style.width = orig;
        else target.style.removeProperty('width');
      });
    }
    if (state.origLayout) tableEl.style.tableLayout = state.origLayout;
    else tableEl.style.removeProperty('table-layout');
    if (state.origMinWidth) tableEl.style.minWidth = state.origMinWidth;
    else tableEl.style.removeProperty('min-width');
    state.active = false;
    state.customized.clear();
  }

  function attachAutoTable(tableEl) {
    paintAutoGrips(tableEl);
    if (autoStates.has(tableEl)) return;
    const state = {
      active: false,
      initialWidths: [],
      widths: [],
      origWidths: [],
      origLayout: '',
      origMinWidth: '',
      customized: new Set(),
    };
    autoStates.set(tableEl, state);

    tableEl.addEventListener('pointerdown', event => {
      if (event.button !== 0) return;
      const grip = event.target.closest?.(`.${GRIP_CLASS}`);
      if (!grip) return;
      const ths = autoHeaderCells(tableEl);
      if (!ths) return;
      const colIndex = ths.indexOf(grip.parentElement);
      if (colIndex < 0) return;
      event.preventDefault();
      event.stopPropagation();

      if (!state.active || state.widths.length !== ths.length) {
        const targets = autoColumnTargets(tableEl, ths);
        state.origLayout = tableEl.style.tableLayout;
        state.origMinWidth = tableEl.style.minWidth;
        state.origWidths = targets.map(target => target.style.width);
        state.initialWidths = ths.map(th => Math.max(MIN_WIDTH, Math.round(th.getBoundingClientRect().width)));
        state.widths = state.initialWidths.slice();
        state.customized.clear();
        state.active = true;
        applyAutoWidths(tableEl, state);
      }

      const startX = event.clientX;
      const startWidth = state.widths[colIndex];
      const total = tableEl.getBoundingClientRect().width;
      const limit = Math.max(MIN_WIDTH, Math.round(total * 2), Math.round(startWidth));
      grip.classList.add('active');
      document.body.classList.add('col-resizing');
      try { grip.setPointerCapture(event.pointerId); } catch { /* 退回全局监听 */ }

      const move = moveEvent => {
        if (moveEvent.buttons === 0) { up(); return; }
        state.widths[colIndex] = clamp(startWidth + moveEvent.clientX - startX, MIN_WIDTH, limit);
        state.customized.add(colIndex);
        applyAutoWidths(tableEl, state);
      };
      const up = () => {
        grip.classList.remove('active');
        document.body.classList.remove('col-resizing');
        try { grip.releasePointerCapture(event.pointerId); } catch { /* 已自动释放 */ }
        window.removeEventListener('pointermove', move);
        window.removeEventListener('pointerup', up);
        window.removeEventListener('pointercancel', up);
        window.removeEventListener('blur', up);
      };
      window.addEventListener('pointermove', move);
      window.addEventListener('pointerup', up);
      window.addEventListener('pointercancel', up);
      window.addEventListener('blur', up);
    });

    tableEl.addEventListener('dblclick', event => {
      const grip = event.target.closest?.(`.${GRIP_CLASS}`);
      if (!grip || !state.active) return;
      const ths = autoHeaderCells(tableEl);
      if (!ths) return;
      const colIndex = ths.indexOf(grip.parentElement);
      if (colIndex < 0 || !state.customized.has(colIndex)) return;
      state.widths[colIndex] = state.initialWidths[colIndex] ?? MIN_WIDTH;
      state.customized.delete(colIndex);
      if (state.customized.size === 0) resetAutoTable(tableEl, state);
      else applyAutoWidths(tableEl, state);
    });

    tableEl.addEventListener('click', event => {
      if (event.target.closest?.(`.${GRIP_CLASS}`)) event.stopPropagation();
    });
  }

  /** 扫描全部已登记表（含卸载重挂载）及全站任意原生 <Table> */
  function scanTables() {
    const managed = new Set();
    for (const table of TABLES) {
      const root = rootOf(table);
      if (!root) continue;
      managed.add(root);
      if (table.boundRoot !== root) attach(table);
    }
    for (const tableEl of document.querySelectorAll('table[data-slot="table"]')) {
      if (managed.has(tableEl)) continue;
      if (tableEl.classList.contains('acct-table')) continue;
      if (tableEl.getAttribute('data-col-resize') === 'false') continue;
      attachAutoTable(tableEl);
    }
  }

  let docObserverStarted = false;
  function ensureDocumentObserver() {
    if (docObserverStarted || typeof MutationObserver !== 'function') return;
    docObserverStarted = true;
    let pending = false;
    new MutationObserver(() => {
      if (pending) return;
      pending = true;
      const flush = () => { pending = false; scanTables(); };
      if (typeof requestAnimationFrame === 'function') requestAnimationFrame(flush);
      else Promise.resolve().then(flush);
    }).observe(document.documentElement, { childList: true, subtree: true });
  }

  /** 注册：root 在就立刻接入，不在则由统一文档观察者在挂载后自动接入 */
  function register(table) {
    TABLES.push(table);
    if (rootOf(table)) attach(table);
    ensureDocumentObserver();
  }

  for (const table of TABLES.slice()) {
    if (rootOf(table)) attach(table);
  }
  scanTables();
  ensureDocumentObserver();

  /**
   * 按 id 重画某张表：列设置改了显隐 / 顺序之后调它。
   */
  function repaint(id) {
    const table = TABLES.find(item => item.id === id);
    if (!table) return;
    if (!rootOf(table)) { ensureDocumentObserver(); return; }
    attach(table);
  }

  // 供别处重画用（表格自己重绘了列宽骨架时调一次）
  let resizeRaf = 0;
  window.addEventListener('resize', () => {
    if (resizeRaf) return;
    resizeRaf = requestAnimationFrame(() => {
      resizeRaf = 0;
      for (const table of TABLES) {
        if (table.mode === 'table' && rootOf(table)) paint(table);
      }
    });
  });

  window.wbTableColumns = { paint, grips: paintGrips, register, repaint };
})();
