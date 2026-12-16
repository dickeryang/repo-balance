import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import * as ipc from '../ipc/commands'
import { onScanDone, onScanProgress, onScanError } from '../ipc/events'
import type { UnlistenFn } from '@tauri-apps/api/event'
import type { RepoSnapshot, ScanReport, CheckerFeedRow, ProgressEvent, ScanConfig, ScaleEstimate, HistoryEntry, HistoryCompare, Finding, TrendPoint, TrendRepo, BatchItem, BatchSummary } from '../types/models'
import { ALL_CHECKER_IDS } from '../types/models'

const DEFAULT_CONFIG: ScanConfig = {
  bigFileThreshold: 1_048_576,
  zombieBranchDays: 90,
  enabledCheckers: [...ALL_CHECKER_IDS],
  maxCommits: null,
  sinceDays: null,
  customRules: [],
}
/** 旧版 localStorage 键：仅用于一次性迁移，读走后即清理。 */
const HISTORY_KEY = 'rb-scan-history'
/** 历史保留上限（全局，跨仓库）；趋势图与历史页均如实标注该上限。 */
export const HISTORY_MAX = 20

/**
 * 读取本地扫描配置；损坏 / 缺失时回退默认值。
 *
 * 与下方若干纯函数一并以 `export` 暴露，专供单元测试直接覆盖
 * （`scan.test.ts`）；应用代码只消费 store 实例，不要直接调用。
 */
export function loadConfig(): ScanConfig {
  let cfg: ScanConfig = { ...DEFAULT_CONFIG, enabledCheckers: [...ALL_CHECKER_IDS] }
  try {
    const raw = localStorage.getItem('rb-scan-config')
    if (raw) {
      const parsed: unknown = JSON.parse(raw)
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        cfg = { ...cfg, ...(parsed as Partial<ScanConfig>) }
      }
    }
  } catch {
    /* localStorage 不可用时回退默认 */
  }
  // 阈值 0 / 非法值归一化为默认，与后端 dto.rs 的 to_core_config 双层防护：
  // 清空输入框或旧持久化数据不应让所有文件成「大文件」/所有旧分支成僵尸。
  if (!(typeof cfg.bigFileThreshold === 'number' && cfg.bigFileThreshold > 0)) {
    cfg.bigFileThreshold = DEFAULT_CONFIG.bigFileThreshold
  }
  if (!(typeof cfg.zombieBranchDays === 'number' && cfg.zombieBranchDays > 0)) {
    cfg.zombieBranchDays = DEFAULT_CONFIG.zombieBranchDays
  }
  if (!Array.isArray(cfg.enabledCheckers)) {
    cfg.enabledCheckers = [...ALL_CHECKER_IDS]
  }
  if (!Array.isArray(cfg.customRules)) {
    cfg.customRules = []
  }
  return cfg
}

/** 单条历史的最小形状守卫：缺关键字段的条目（旧版本结构 / 手工构造 /
 * 半截写入）会让 mergeHistory 排序得 NaN、trendSeries 抛 TypeError、
 * compareHistory 得 NaN——直接丢弃比崩溃或污染趋势图诚实。 */
function isHistoryEntry(e: unknown): e is HistoryEntry {
  if (!e || typeof e !== 'object') return false
  const o = e as Partial<HistoryEntry>
  return (
    typeof o.id === 'string' &&
    o.id !== '' &&
    typeof o.savedAt === 'number' &&
    Number.isFinite(o.savedAt) &&
    typeof o.repoPath === 'string' &&
    !!o.report &&
    Array.isArray(o.report.radarPoints) &&
    Array.isArray(o.report.findings)
  )
}

/** 解析历史 JSON；非法内容回退空列表（旧数据损坏不应阻断启动）。 */
export function parseHistory(raw: string | null): HistoryEntry[] {
  if (!raw) return []
  try {
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    const valid = parsed.filter(isHistoryEntry)
    if (valid.length !== parsed.length) {
      console.warn(
        `扫描历史中有 ${parsed.length - valid.length} 条结构不兼容的条目，已跳过`,
      )
    }
    return valid
  } catch {
    return []
  }
}

/**
 * 合并两组历史：现有条目优先（同 id 不覆盖），按保存时间倒序保留最新 HISTORY_MAX 条。
 * 迁移旧数据与导入外部文件共用同一口径。
 */
export function mergeHistory(
  current: HistoryEntry[],
  incoming: HistoryEntry[],
): HistoryEntry[] {
  const ids = new Set(current.map((e) => e.id))
  return [...current, ...incoming.filter((e) => !ids.has(e.id))]
    .sort((a, b) => b.savedAt - a.savedAt)
    .slice(0, HISTORY_MAX)
}

export function repoNameOf(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, '')
  const seg = trimmed.split(/[\\/]/).pop()
  return seg || trimmed
}

/**
 * 总分（已覆盖维度平均），全部维度未覆盖时返回 null。
 *
 * 历史列表 / 趋势图 / 对比面板共用：必须区分「0 分」与「无结论」，否则会把
 * N/A 画成断崖下跌（诚信口径：未覆盖维度不参与、不伪造）。
 */
export function totalOrNullOf(report: ScanReport): number | null {
  const scores = report.radarPoints.map((p) => p.score).filter((s): s is number => s !== null)
  if (scores.length === 0) return null
  return Math.round(scores.reduce((a, b) => a + b, 0) / scores.length)
}

/** 单轮扫描的收尾结果（批量串行扫描用 promise 串起每一轮）。 */
interface ScanOutcome {
  /** 完成的报告；失败为 null。 */
  report: ScanReport | null
  /** 失败原因；成功为 null。 */
  error: string | null
  /** 批量在途时被 resetToConnect 中止：当前轮按跳过处理。 */
  aborted?: boolean
}

export const useScanStore = defineStore('scan', () => {
  /** 视图：1 接入 / 2 扫描 / 3 报告 / 4 历史 / 5 批量看板 / 6 设置。 */
  const currentView = ref<1 | 2 | 3 | 4 | 5 | 6>(1)
  const selectedPath = ref<string | null>(null)
  /** 远程体检的目标 URL（本地扫描为 null）：进度页用它显示「正在扫哪个仓库」。 */
  const remoteUrl = ref<string | null>(null)
  const repoInfo = ref<RepoSnapshot | null>(null)
  const repoError = ref<string | null>(null)
  const isScanning = ref(false)
  const progress = ref<ProgressEvent | null>(null)
  const checkerFeed = ref<CheckerFeedRow[]>([])
  const report = ref<ScanReport | null>(null)
  const isCancelled = ref(false)
  const activeFilter = ref('all')
  const expandedFindings = ref<Set<string>>(new Set())
  const scanConfig = ref<ScanConfig>(loadConfig())
  // 历史自文件异步加载（initHistory），初始为空列表。
  const history = ref<HistoryEntry[]>([])
  const scaleEstimate = ref<ScaleEstimate | null>(null)
  /** 历史是否已从应用数据目录载入（未完成时写入会被丢弃，防覆盖旧数据）。 */
  let historyLoaded = false

  // 扫描代际号：每次开启新扫描自增；事件回调按注册时捕获的代际过滤，
  // 迟到的陈旧事件（上一轮扫描的 scan-done 等）直接丢弃。
  let scanToken = 0
  // 后端代际号：由 startScan / startRemoteScan 返回，取消时回传做 CAS 校验，
  // 与前端 scanToken 配合形成双层防护（旧代取消不得落到批量衔接的下一轮）。
  let activeGeneration: number | null = null
  // 启动命令尚未返回代际号时的取消意图：代际号到达后立即补发取消。
  let pendingCancel = false
  // 启动命令进行中（尚未拿到后端代际号）：期间到达的扫描事件按代际号暂存，
  // 拿到本轮代际后只应用匹配的一代，旧轮迟到事件被丢弃。
  let launchInProgress = false
  const pendingProgress = new Map<number, ProgressEvent>()
  const pendingTerminal = new Map<
    number,
    { kind: 'done'; report: ScanReport } | { kind: 'error'; error: string }
  >()
  let flushScanEvents: ((generation: number) => void) | null = null
  // 在途启动命令的收尾 promise（含失效轮次自动补发取消），下一次启动前等待。
  let launchPending: Promise<void> | null = null
  // resetToConnect 发出的取消 IPC 屏障：下一次启动前等待取消生效。
  let cancelBarrier: Promise<void> | null = null
  // 当前扫描的事件监听注销器：startScan 时注册，结束/重置时注销。
  let unlisteners: Promise<UnlistenFn>[] = []

  // 批量体检：队列项、整批状态与「当前这一轮」的收尾回调。
  const batchItems = ref<BatchItem[]>([])
  const batchRunning = ref(false)
  const batchCancelled = ref(false)
  const batchStartedAt = ref<number | null>(null)
  const batchFinishedAt = ref<number | null>(null)
  // 非空 = 当前这一轮属于批量：scan-done / scan-error 交给它收尾，不切视图。
  let batchSettle: ((outcome: ScanOutcome) => void) | null = null

  const filteredFindings = computed(() => {
    if (!report.value) return []
    const filter = activeFilter.value
    if (filter === 'all') return report.value.findings
    if (['critical', 'warning', 'info'].includes(filter)) {
      return report.value.findings.filter((f) => f.severity === filter)
    }
    return report.value.findings.filter((f) => f.category === filter)
  })

  const totalScore = computed(() => {
    if (!report.value) return 0
    const scores = report.value.radarPoints
      .map((p) => p.score)
      .filter((s): s is number => s !== null)
    if (scores.length === 0) return 0
    return Math.round(scores.reduce((a, b) => a + b, 0) / scores.length)
  })

  /** 历史中出现过的仓库（按最近一次扫描时间倒序），供趋势图选择。 */
  const trendRepos = computed<TrendRepo[]>(() => {
    const map = new Map<string, TrendRepo>()
    for (const e of history.value) {
      const cur = map.get(e.repoPath)
      if (cur) {
        cur.count += 1
        if (e.savedAt > cur.latestAt) cur.latestAt = e.savedAt
      } else {
        map.set(e.repoPath, {
          repoPath: e.repoPath,
          repoName: e.repoName,
          count: 1,
          latestAt: e.savedAt,
        })
      }
    }
    return [...map.values()].sort((a, b) => b.latestAt - a.latestAt)
  })

  /**
   * 指定仓库的趋势点（按保存时间升序）。
   *
   * 维度评分取自当次报告的 radarPoints：N/A 维度保持 null，趋势图据此断线，
   * 不做插值（插值等于伪造未覆盖维度的结论）。
   */
  function trendSeries(repoPath: string): TrendPoint[] {
    return history.value
      .filter((e) => e.repoPath === repoPath)
      .map((e) => ({
        savedAt: e.savedAt,
        total: totalOrNullOf(e.report),
        dims: Object.fromEntries(e.report.radarPoints.map((p) => [p.key, p.score])),
      }))
      .sort((a, b) => a.savedAt - b.savedAt)
  }

  /** 批量体检汇总：评分只统计已完成仓库，未覆盖维度不参与平均。 */
  const batchSummary = computed<BatchSummary>(() => {
    const items = batchItems.value
    const done = items.filter((i) => i.status === 'done')
    const scored = done.filter((i) => i.total !== null)
    const ranked = [...scored].sort((a, b) => (b.total ?? 0) - (a.total ?? 0))
    return {
      total: items.length,
      done: done.length,
      skipped: items.filter((i) => i.status === 'skipped').length,
      failed: items.filter((i) => i.status === 'failed').length,
      avgScore:
        scored.length > 0
          ? Math.round(scored.reduce((sum, i) => sum + (i.total ?? 0), 0) / scored.length)
          : null,
      best: ranked[0] ?? null,
      worst: ranked[ranked.length - 1] ?? null,
      findingCount: done.reduce((sum, i) => sum + i.findingCount, 0),
      criticalCount: done.reduce((sum, i) => sum + i.criticalCount, 0),
      durationMs: batchStartedAt.value
        ? (batchFinishedAt.value ?? Date.now()) - batchStartedAt.value
        : 0,
    }
  })

  async function selectDirectory() {
    const path = await ipc.selectDirectory()
    if (path) {
      selectedPath.value = path
      repoError.value = null
      await fetchRepoInfo(path)
    }
  }

  /** 仓库快照代际号：快速切换仓库（A 慢 IO 未返回又选 B）时丢弃过期结果，
   * 防止 A 的快照在 B 之后到达、把界面盖成「路径是 B、快照是 A」的错位组合。 */
  let repoInfoToken = 0

  async function fetchRepoInfo(path: string) {
    const token = ++repoInfoToken
    try {
      const info = await ipc.repoInfo(path)
      if (token !== repoInfoToken) return
      repoInfo.value = info
      repoError.value = null
    } catch (e) {
      if (token !== repoInfoToken) return
      repoInfo.value = null
      scaleEstimate.value = null
      repoError.value = String(e)
      return
    }
    // 规模预估失败不影响扫描（只是少一条提示），静默降级。
    try {
      const est = await ipc.scanEstimate(path)
      if (token !== repoInfoToken) return
      scaleEstimate.value = est
    } catch {
      if (token !== repoInfoToken) return
      scaleEstimate.value = null
    }
  }

  /**
   * 启动时载入扫描历史：优先应用数据目录文件；
   * 首次运行把旧版 localStorage 数据一次性迁入文件后清理旧键。
   */
  async function initHistory() {
    let entries: HistoryEntry[] = []
    let loaded = false
    try {
      entries = parseHistory(await ipc.loadScanHistory())
      loaded = true
    } catch (e) {
      // 载入失败时文件内容未知，标记为未载入以暂停写入，避免覆盖已有历史。
      console.error('读取扫描历史失败:', e)
    }

    let legacy: HistoryEntry[] = []
    try {
      legacy = parseHistory(localStorage.getItem(HISTORY_KEY))
    } catch {
      legacy = []
    }
    if (legacy.length > 0) {
      // 合并去重后写回文件，再移除旧键（迁移只做一次）。
      entries = mergeHistory(entries, legacy)
      try {
        localStorage.removeItem(HISTORY_KEY)
      } catch {
        /* 忽略清理失败 */
      }
    }

    history.value = entries
    historyLoaded = loaded
    if (legacy.length > 0) await persistHistory(entries)
  }

  /**
   * 导入外部历史文件：与现有历史按 id 合并去重，保留最新的 HISTORY_MAX 条。
   * 返回新增条数（去重后真正并入的条数）；返回 -1 表示用户取消，由调用方决定提示。
   */
  async function importHistory(): Promise<number> {
    const raw = await ipc.importScanHistory()
    if (raw === null) return -1
    const incoming = parseHistory(raw)
    const existingIds = new Set(history.value.map((e) => e.id))
    const added = incoming.filter((e) => !existingIds.has(e.id)).length
    const merged = mergeHistory(history.value, incoming)
    history.value = merged
    await persistHistory(merged)
    return added
  }

  /** 导出全部历史为 JSON 文件；返回实际保存路径（用户取消时为 null）。 */
  async function exportHistory(): Promise<string | null> {
    return ipc.exportScanHistory(JSON.stringify(history.value, null, 2))
  }

  /** 历史写盘串行链：连续写入（快速连删 / 连存）按调用顺序落盘。
   * 若并发写盘，乱序完成会让旧快照后到而覆盖新快照（下次启动时已删条目
   * 「复活」）——与批量扫描串行写盘是同一问题域。 */
  let persistChain: Promise<void> = Promise.resolve()

  /** 把历史写入应用数据目录文件（未载入完成时跳过，避免覆盖已有数据）。 */
  function persistHistory(entries: HistoryEntry[]): Promise<void> {
    if (!historyLoaded) {
      console.warn('扫描历史尚未载入完成，本次跳过写入')
      return Promise.resolve()
    }
    const run = persistChain.then(() => ipc.saveScanHistory(JSON.stringify(entries)))
    persistChain = run.then(
      () => undefined,
      (e) => {
        console.error('保存扫描历史失败:', e)
      },
    )
    return persistChain
  }

  /** 应用规模预估给出的建议限制（大仓库一键收敛历史范围）。 */
  function applySuggestedLimits() {
    const est = scaleEstimate.value
    if (!est) return
    setScanConfig({
      ...scanConfig.value,
      maxCommits: est.suggestedMaxCommits,
      sinceDays: est.suggestedSinceDays,
    })
  }

  /** 注销当前扫描的事件监听。 */
  function unlistenScanEvents() {
    flushScanEvents = null
    pendingProgress.clear()
    pendingTerminal.clear()
    unlisteners.forEach((p) => p.then((fn) => fn()).catch(() => {}))
    unlisteners = []
  }

  /** 检查器 feed 初始行：按启用列表（空 = 全部）预置待运行行。 */
  function freshCheckerFeed(): CheckerFeedRow[] {
    const ids =
      scanConfig.value.enabledCheckers.length > 0
        ? scanConfig.value.enabledCheckers
        : [...ALL_CHECKER_IDS]
    return ids.map((id) => ({ checkerId: id, status: 'pending', findingCount: 0 }))
  }

  /** 注册本轮扫描的事件监听；回调按前端轮次与后端代际号双重过滤陈旧事件。 */
  function listenScanEvents(token: number) {
    unlistenScanEvents()
    const stale = () => token !== scanToken

    const applyDone = (r: ScanReport) => {
      unlistenScanEvents()
      isScanning.value = false
      activeGeneration = null
      pendingCancel = false
      // 收尾未收到完成事件的检查器行（如取消时中断在 check 阶段）。
      checkerFeed.value = checkerFeed.value.map((row) =>
        row.status === 'done' ? row : { ...row, status: 'done' },
      )
      // 批量模式：只收尾当前这一轮，视图跳转与历史写入由批量调度负责。
      if (batchSettle) {
        batchSettle({ report: r, error: null })
        return
      }
      report.value = r
      isCancelled.value = r.cancelled
      if (!r.cancelled) void saveToHistory(r)
      currentView.value = 3
    }

    const applyProgress = (p: ProgressEvent) => {
      progress.value = p
      if (p.stage === 'check' && p.checkerId) {
        const rows = [...checkerFeed.value]
        let row = rows.find((r) => r.checkerId === p.checkerId)
        if (!row) {
          row = { checkerId: p.checkerId, status: 'pending', findingCount: 0 }
          rows.push(row)
        }
        // 完成事件携带 findingCount（number）；进入事件为 null/undefined。
        if (typeof p.findingCount === 'number') {
          row.status = 'done'
          row.findingCount = p.findingCount
        } else {
          row.status = 'running'
        }
        checkerFeed.value = rows
      }
    }

    const applyError = (error: string) => {
      unlistenScanEvents()
      isScanning.value = false
      activeGeneration = null
      pendingCancel = false
      if (batchSettle) {
        batchSettle({ report: null, error })
        return
      }
      repoError.value = error
      currentView.value = 1
    }

    flushScanEvents = (generation) => {
      const p = pendingProgress.get(generation)
      const terminal = pendingTerminal.get(generation)
      pendingProgress.clear()
      pendingTerminal.clear()
      if (p) applyProgress(p)
      if (terminal) {
        if (terminal.kind === 'done') applyDone(terminal.report)
        else applyError(terminal.error)
      }
    }

    unlisteners = [
      // scan-done：写入报告并跳转报告页；仅完成的扫描保存历史。
      // 取消的扫描后端会推送 cancelled=true 的部分报告，同样经此入口渲染，但不入历史。
      onScanDone((payload) => {
        if (stale()) return
        if (activeGeneration !== null) {
          if (payload.generation !== activeGeneration) return
          applyDone(payload.report)
        } else if (launchInProgress) {
          pendingTerminal.set(payload.generation, { kind: 'done', report: payload.report })
        }
      }),
      // scan-progress：更新进度；check 阶段按 checkerId 维护检查器 feed。
      onScanProgress((p) => {
        if (stale()) return
        if (activeGeneration !== null) {
          if (p.generation !== activeGeneration) return
          applyProgress(p)
        } else if (launchInProgress) {
          pendingProgress.set(p.generation, p)
        }
      }),
      // scan-error：扫描失败，回接入页并展示错误；批量模式仅标记该仓库失败。
      onScanError((payload) => {
        if (stale()) return
        if (activeGeneration !== null) {
          if (payload.generation !== activeGeneration) return
          applyError(payload.error)
        } else if (launchInProgress) {
          pendingTerminal.set(payload.generation, { kind: 'error', error: payload.error })
        }
      }),
    ]
  }

  /** 等待上一轮被放弃的后端启动 / 取消请求收尾（无在途请求时立即返回）。 */
  async function waitForBackendIdle() {
    while (launchPending || cancelBarrier) {
      if (launchPending) await launchPending
      if (cancelBarrier) await cancelBarrier
    }
  }

  /** 携带代际号取消后端扫描，并同步取消态给界面。 */
  async function sendCancel(generation: number) {
    try {
      await ipc.cancelScan(generation)
      isCancelled.value = true
    } catch (e) {
      console.error('取消扫描失败:', e)
      isCancelled.value = false
    }
  }

  /**
   * 发起一轮后端扫描并跟踪其代际号。
   *
   * - 启动命令返回前用户点取消：pendingCancel 在代际号到达后立即补发取消；
   * - 启动命令返回前本轮已被重置 / 更换 / 下一轮取代：立即取消刚领到的
   *   后端扫描，避免遗留占用导致后续扫描报「已有扫描正在进行」；
   * - 扫描事件（scan-done）可能先于 invoke 返回值到达：若本轮已完成
   *   （isScanning 已复位），只保留代际号清理，不覆写为进行中。
   */
  function trackLaunch(
    token: number,
    start: () => Promise<number>,
    onError: (e: unknown) => void,
  ): Promise<void> {
    activeGeneration = null
    pendingCancel = false
    launchInProgress = true
    let launch: Promise<number>
    try {
      launch = Promise.resolve(start())
    } catch (e) {
      launchInProgress = false
      onError(e)
      return Promise.resolve()
    }
    const settlement = launch.then(
      async (generation) => {
        launchInProgress = false
        if (token !== scanToken) {
          try {
            await ipc.cancelScan(generation)
          } catch {
            /* 扫描可能已自行结束 */
          }
          return
        }
        if (!isScanning.value) return
        activeGeneration = generation
        // 代际号到达前已收到的本轮事件（含极快扫描的 scan-done）现在按代际应用。
        flushScanEvents?.(generation)
        if (pendingCancel) {
          pendingCancel = false
          // 若 flush 已用完成 / 失败事件收尾，则无需再向后端发取消。
          if (activeGeneration === generation) await sendCancel(generation)
        }
      },
      (e) => {
        launchInProgress = false
        if (token !== scanToken) return
        onError(e)
      },
    )
    const wrapped = settlement.finally(() => {
      if (launchPending === wrapped) launchPending = null
    })
    launchPending = wrapped
    return wrapped
  }

  async function startScan(path: string) {
    // 防重入：扫描未结束前拒绝再次发起（本地 / 远程 / 批量同一不变量），
    // 否则两轮扫描的进度事件与取消标志会交叉污染。当前 UI 下接入页在扫描中
    // 不可见（v-show 隐藏），此防线保证未来新增任何入口都不破坏该前提。
    if (isScanning.value) return
    isScanning.value = true
    isCancelled.value = false
    remoteUrl.value = null
    report.value = null
    progress.value = null
    repoError.value = null // 错误态下直接重试：旧错误不残留到下一轮
    // 初始化检查器 feed：按启用列表（空 = 全部）预置待运行行，
    // 扫描开始后由 check 阶段进度事件驱动 running → done。
    checkerFeed.value = freshCheckerFeed()
    const token = ++scanToken
    listenScanEvents(token)
    // 上一轮被放弃但后端仍在启动 / 取消中：等其收尾再发起新轮。
    if (launchPending || cancelBarrier) {
      await waitForBackendIdle()
      if (token !== scanToken) return
    }
    await trackLaunch(
      token,
      () => ipc.startScan(path, scanConfig.value),
      (e) => {
        unlistenScanEvents()
        isScanning.value = false
        repoError.value = String(e)
        currentView.value = 1
      },
    )
  }

  /** 远程仓库体检：URL 浅克隆到临时目录后扫描（与本地扫描共用事件流）。 */
  async function startRemoteScan(url: string) {
    // 与 startScan 同一防重入不变量（见上）。
    if (isScanning.value) return
    isScanning.value = true
    isCancelled.value = false
    // 远程来源没有本地路径：清空本地仓库状态，避免进度页 / 接入页混用两套目标。
    selectedPath.value = null
    repoInfo.value = null
    scaleEstimate.value = null
    remoteUrl.value = url
    report.value = null
    progress.value = null
    repoError.value = null // 错误态下直接改 URL 重试：旧错误不残留到下一轮
    checkerFeed.value = freshCheckerFeed()
    const token = ++scanToken
    listenScanEvents(token)
    setCurrentView(2)
    if (launchPending || cancelBarrier) {
      await waitForBackendIdle()
      if (token !== scanToken) return
    }
    await trackLaunch(
      token,
      () => ipc.startRemoteScan(url, 1, scanConfig.value),
      (e) => {
        unlistenScanEvents()
        isScanning.value = false
        repoError.value = String(e)
        currentView.value = 1
      },
    )
  }

  async function cancelScan() {
    if (activeGeneration !== null) {
      await sendCancel(activeGeneration)
      return
    }
    if (launchPending) {
      // 代际号尚未返回：登记取消意图，代际号到达后由 trackLaunch 立即补发。
      pendingCancel = true
      isCancelled.value = true
    }
  }

  /** 批量选择仓库目录：多选后立即按队列串行体检（不预先校验是否为 git 仓库）。 */
  async function selectDirectoriesForBatch() {
    if (batchRunning.value || isScanning.value) return
    let paths: string[] = []
    try {
      paths = await ipc.selectDirectories()
    } catch (e) {
      repoError.value = String(e)
      return
    }
    if (paths.length === 0) return
    await startBatch(paths)
  }

  /**
   * 批量体检：按队列串行扫描。
   *
   * 复用单仓扫描的事件流（每轮重新注册 / 注销监听，靠代际号过滤陈旧事件），
   * 因此不需要新增 Rust 命令；单仓失败只在队列里标红，不中断整批。
   * 完成的仓库照常写入扫描历史（趋势图据此可看演进）。
   */
  async function startBatch(paths: string[]) {
    if (batchRunning.value || paths.length === 0) return
    // 去重（同目录被选两次只扫一次），保留用户选择的顺序。
    const seen = new Set<string>()
    batchItems.value = paths
      .filter((p) => {
        if (seen.has(p)) return false
        seen.add(p)
        return true
      })
      .map((path) => ({
        path,
        name: repoNameOf(path),
        status: 'pending' as const,
        total: null,
        findingCount: 0,
        criticalCount: 0,
        durationMs: 0,
        error: null,
        report: null,
      }))
    batchRunning.value = true
    batchCancelled.value = false
    batchStartedAt.value = Date.now()
    batchFinishedAt.value = null
    repoError.value = null
    setCurrentView(5)

    for (const item of batchItems.value) {
      if (batchCancelled.value) {
        item.status = 'skipped'
        continue
      }
      item.status = 'running'
      item.error = null
      isScanning.value = true
      isCancelled.value = false
      report.value = null
      progress.value = null
      checkerFeed.value = freshCheckerFeed()

      const startedAt = Date.now()
      if (launchPending || cancelBarrier) {
        await waitForBackendIdle()
        if (batchCancelled.value) {
          item.status = 'skipped'
          continue
        }
      }
      // 每轮一个 promise：scan-done / scan-error 都经 batchSettle 收尾。
      const outcome = await new Promise<ScanOutcome>((resolve) => {
        batchSettle = resolve
        const token = ++scanToken
        listenScanEvents(token)
        trackLaunch(
          token,
          () => ipc.startScan(item.path, scanConfig.value),
          (e) => {
            if (token !== scanToken) return
            unlistenScanEvents()
            isScanning.value = false
            resolve({ report: null, error: String(e) })
          },
        )
      })
      batchSettle = null
      item.durationMs = Date.now() - startedAt

      const result = outcome.report
      if (outcome.aborted) {
        // resetToConnect 中止整批：当前轮按跳过处理（不是失败）。
        item.status = 'skipped'
        item.error = null
        batchCancelled.value = true
        continue
      }
      if (!result) {
        item.status = 'failed'
        item.error = outcome.error ?? '未知错误'
        continue
      }
      if (result.cancelled) {
        // 用户取消：当前仓库标记跳过，并中止后续仓库。
        item.status = 'skipped'
        batchCancelled.value = true
        continue
      }
      item.status = 'done'
      item.total = totalOrNullOf(result)
      item.findingCount = result.findings.length
      item.criticalCount = result.findings.filter((f) => f.severity === 'critical').length
      item.report = result
      // 串行写盘：避免整批多次写入乱序完成导致历史文件回退
      await saveToHistory(result)
    }

    // 取消后把仍处于等待态的仓库统一标记为跳过（与队列现状一致）。
    if (batchCancelled.value) {
      batchItems.value = batchItems.value.map((i) =>
        i.status === 'pending' ? { ...i, status: 'skipped' } : i,
      )
    }
    batchRunning.value = false
    batchFinishedAt.value = Date.now()
    isScanning.value = false
    isCancelled.value = false
    progress.value = null
  }

  /** 取消批量：取消当前仓库的扫描，剩余仓库标记跳过（不继续排队）。 */
  async function cancelBatch() {
    if (!batchRunning.value) return
    batchCancelled.value = true
    await cancelScan()
  }

  /** 清空批量队列（仅在整批结束后可用）。 */
  function clearBatch() {
    if (batchRunning.value) return
    batchItems.value = []
    batchStartedAt.value = null
    batchFinishedAt.value = null
    batchCancelled.value = false
  }

  /**
   * 打开批量结果中的某份报告：复用报告页。
   *
   * 批量只回传报告、不回传快照，这里按需补取仓库信息；仓库已被移动 / 删除时
   * 快照取不到也不影响报告本身渲染（快照只用于头部摘要）。
   */
  async function openBatchReport(index: number) {
    const item = batchItems.value[index]
    if (!item?.report) return
    report.value = item.report
    selectedPath.value = item.path
    repoInfo.value = null
    scaleEstimate.value = null
    isCancelled.value = false
    progress.value = null
    currentView.value = 3
    const token = ++repoInfoToken // 快照慢返回时不得盖掉后续状态
    try {
      const info = await ipc.repoInfo(item.path)
      if (token !== repoInfoToken) return
      repoInfo.value = info
    } catch {
      /* 仓库不可达：保留报告视图，仅缺快照摘要 */
    }
  }

  /** 导出报告；IPC 失败时抛错由调用方提示（不再吞错静默返回 null）。 */
  async function exportReport(format: string): Promise<string | null> {
    if (!report.value) return null
    return await ipc.exportReport(format, report.value)
  }

  function setFilter(filter: string) {
    activeFilter.value = filter
  }

  function toggleFinding(id: string) {
    const next = new Set(expandedFindings.value)
    if (next.has(id)) {
      next.delete(id)
    } else {
      next.add(id)
    }
    expandedFindings.value = next
  }

  function resetToConnect() {
    // 批量在途：先让当前这一轮以「跳过」收尾，否则批量循环会等一个永不到来
    // 的完成事件（下面会注销监听并使代际号失效），队列将永久停在「进行中」。
    if (batchSettle) {
      batchSettle({ report: null, error: null, aborted: true })
      batchSettle = null
    }
    if (batchRunning.value) batchCancelled.value = true
    scanToken++ // 使任何在途扫描的迟到事件全部失效
    repoInfoToken++ // 在途的快照请求同样失效，回填被清空的状态没有意义
    // 取消后端仍在运行的扫描（reset 不再只是清前端状态）。若启动命令尚未
    // 返回代际号，trackLaunch 会在代际号到达后发现 token 失效并立即补发取消；
    // 下一次启动会先等待 launchPending / cancelBarrier，避免撞上后端占用。
    pendingCancel = false
    const generation = activeGeneration
    activeGeneration = null
    if (generation !== null) {
      const cancel = ipc.cancelScan(generation).catch(() => {})
      const barrier = cancel.finally(() => {
        if (cancelBarrier === barrier) cancelBarrier = null
      })
      cancelBarrier = barrier
    }
    unlistenScanEvents()
    currentView.value = 1
    selectedPath.value = null
    remoteUrl.value = null
    repoInfo.value = null
    repoError.value = null
    isScanning.value = false
    progress.value = null
    checkerFeed.value = []
    report.value = null
    isCancelled.value = false
    activeFilter.value = 'all'
    expandedFindings.value = new Set()
    scaleEstimate.value = null
  }

  /** 更换仓库：中止在途扫描 / 批量并取消后端，清空全部状态回到接入页。 */
  async function switchRepo() {
    // resetToConnect 已负责中止在途批量与取消后端扫描（含启动中的轮次）。
    resetToConnect()
  }

  function setCurrentView(view: 1 | 2 | 3 | 4 | 5 | 6) {
    currentView.value = view
  }

  /** 更新扫描配置并持久化到 localStorage。 */
  function setScanConfig(cfg: ScanConfig) {
    scanConfig.value = cfg
    try {
      localStorage.setItem('rb-scan-config', JSON.stringify(cfg))
    } catch {
      /* 忽略持久化失败 */
    }
  }

  /** 将完成的扫描报告保存到历史列表（最多保留 HISTORY_MAX 条）。 */
  /**
   * 把扫描结果写入历史并持久化（返回写盘的 promise）。
   *
   * 批量扫描必须 `await` 本方法：整批会连续写入多次，不 await 时多个
   * `saveScanHistory` 可能并发落盘并乱序完成，文件里留下旧快照（历史回退）。
   */
  async function saveToHistory(r: ScanReport) {
    const entry: HistoryEntry = {
      id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
      savedAt: Date.now(),
      repoPath: r.repoPath,
      repoName: repoNameOf(r.repoPath),
      totalScore: totalOrNullOf(r),
      findingCount: r.findings.length,
      report: r,
    }
    const next = [entry, ...history.value].slice(0, HISTORY_MAX)
    history.value = next
    await persistHistory(next)
  }

  /** 删除指定历史条目（返回串行写盘 promise，可 await 确保落盘完成）。 */
  function deleteHistory(id: string): Promise<void> {
    const next = history.value.filter((e) => e.id !== id)
    history.value = next
    return persistHistory(next)
  }

  /** 清空全部历史。 */
  function clearHistory(): Promise<void> {
    history.value = []
    return persistHistory([])
  }

  /** 对比两条历史：以 baseline 为基准、target 为对照，计算新增/消除/不变发现项。 */
  function compareHistory(idA: string, idB: string): HistoryCompare | null {
    const baseline = history.value.find((e) => e.id === idA)
    const target = history.value.find((e) => e.id === idB)
    if (!baseline || !target) return null
    // 跨仓库不可对比：findings 按 id 做集合差会把「另一个仓库本来就没有」
    // 误报成「已消除」，分数差也不是同一仓库的演进。UI 已禁止配对，
    // 这里再兜一层防止其它入口绕过。
    if (baseline.repoPath !== target.repoPath) return null
    const baselineIds = new Set(baseline.report.findings.map((f) => f.id))
    const targetIds = new Set(target.report.findings.map((f) => f.id))
    const addedFindings: Finding[] = []
    const commonFindings: Finding[] = []
    for (const f of target.report.findings) {
      if (baselineIds.has(f.id)) commonFindings.push(f)
      else addedFindings.push(f)
    }
    const resolvedFindings = baseline.report.findings.filter((f) => !targetIds.has(f.id))
    return {
      baseline,
      target,
      // 任一侧无结论（全 N/A）时差值为 null：0 分参与差值会伪造「跌了很多」
      scoreDelta:
        baseline.totalScore === null || target.totalScore === null
          ? null
          : target.totalScore - baseline.totalScore,
      findingCountDelta: target.findingCount - baseline.findingCount,
      addedFindings,
      resolvedFindings,
      commonFindings,
    }
  }

  return {
    currentView,
    selectedPath,
    remoteUrl,
    repoInfo,
    repoError,
    isScanning,
    progress,
    checkerFeed,
    report,
    isCancelled,
    activeFilter,
    expandedFindings,
    scanConfig,
    history,
    scaleEstimate,
    filteredFindings,
    totalScore,
    trendRepos,
    trendSeries,
    batchItems,
    batchRunning,
    batchCancelled,
    batchStartedAt,
    batchFinishedAt,
    batchSummary,
    startBatch,
    cancelBatch,
    clearBatch,
    openBatchReport,
    selectDirectoriesForBatch,
    selectDirectory,
    fetchRepoInfo,
    initHistory,
    applySuggestedLimits,
    importHistory,
    exportHistory,
    startScan,
    startRemoteScan,
    cancelScan,
    exportReport,
    switchRepo,
    setFilter,
    toggleFinding,
    resetToConnect,
    setCurrentView,
    setScanConfig,
    deleteHistory,
    clearHistory,
    compareHistory,
  }
})
