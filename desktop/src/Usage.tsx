// Agent Switch — Usage Insights.
//
// Two data sources, shown side by side on purpose:
//   * client tokens  — parsed from the per-profile Claude/Codex transcripts
//     (message.usage / token_count), de-duplicated by message id;
//   * server cache  — vLLM /metrics (prefix_cache_hits_total), the only
//     trustworthy cache number when the Anthropic-compatible gateway does
//     not return cache_read_input_tokens (it currently does not).
//
// Everything is drawn with plain SVG so the page stays dependency-free and
// matches the app's clean light theme.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import {
  api,
  errorMessage,
  type ProfileView,
  type Session,
  type SessionUsage,
  type ServerCacheStats,
} from "./api";
import { useI18n } from "./i18n";

interface Props {
  profiles: ProfileView[];
}

interface Row {
  session: Session;
  usage: SessionUsage;
}

const ZH = {
  title: "用量洞察",
  subtitle:
    "Token 消耗、缓存命中与逐轮趋势。客户端来自本地记录，服务端来自 vLLM /metrics。",
  refresh: "刷新",
  loading: "正在扫描会话…",
  exportCsv: "导出 CSV",
  exporting: "导出中…",
  exportDone: "已导出",
  exportFailed: "导出失败",
  exportHint: "导出全部会话的逐条请求（不受筛选影响）",
  rangeAll: "全部",
  range7: "近 7 天",
  range30: "近 30 天",
  searchPlaceholder: "搜索会话、模型、配置…",
  allProfiles: "全部配置",
  scopeLabel: "范围",
  scopeEmptyTitle: "该配置当前没有可显示的数据",
  scopeEmptyBody: "服务可能未启动，或还没有产生请求；可以切回全部配置。",
  allEngines: "全部 CLI",
  statPrompt: "总处理 Tokens",
  statPromptSub: "输入 + 缓存读取 + 缓存写入",
  statCacheRead: "缓存读取（累计）",
  cumulativeHit: "累计命中率",
  unreported: "未上报",
  unreportedHint: "该网关未返回 cache 字段；本地 vLLM 需要 --enable-prompt-tokens-details",
  statCacheReadSub: "命中前缀缓存的 prompt tokens",
  statOutput: "输出 Tokens",
  statOutputSub: "模型生成的 tokens",
  statHit: "客户端累计命中率",
  statHitSub: "仅统计网关上报的 cache token",
  statSessions: "会话 / 轮次",
  statSessionsSub: "有 token 记录的会话",
  bannerTitle: "这个网关没有上报 cache_read",
  bannerBody:
    "本地 vLLM 需要在启动参数加 --enable-prompt-tokens-details，Anthropic 入口才会返回 cache_read_input_tokens。旧请求没有该字段时，表格用 SV 标记该配置的服务端整体命中率（来自 vLLM /metrics）。",
  serverBadge: "SV",
  serverFallbackHint: "近 30 轮没有客户端 cache 字段，显示该配置的服务端整体命中率（vLLM /metrics）",
  trendTitle: "近 14 天趋势",
  trendSub: "柱：处理 tokens（绿=缓存读取）；线：命中率",
  dailyAvg: "日均",
  peakDay: "峰值",
  cacheTitle: "缓存健康",
  cacheSub: "客户端命中 + 本地 vLLM 服务端",
  clientSide: "客户端",
  serverSide: "服务端",
  cacheDetailsTitle: "统计口径",
  noServerData: "当前范围没有服务端数据",
  noData: "无数据",
  clearFilters: "清除筛选",
  live: "实时",
  trendLegendPrompt: "未命中",
  trendLegendCache: "缓存读取",
  trendLegendHit: "命中率",
  tableTitle: "会话用量",
  tableSub: "按最近活动排序；点击行查看逐轮明细",
  colSession: "会话",
  colModel: "模型",
  colTokens: "输入 / 缓存 / 输出",
  colHit: "近 30 轮",
  colTurns: "轮次",
  colTime: "最近活动",
  emptyTitle: "还没有用量数据",
  emptyBody: "运行一次 Claude 或 Codex 会话后，这里会自动出现 token 统计。",
  errorPrefix: "读取用量失败",
  drawerComposition: "Token 构成",
  drawerTurns: "逐轮用量",
  drawerNoTurns: "这些记录没有可用的时间戳。",
  serverTitle: "服务端缓存",
  serverSub: "vLLM prefix cache · 实时 /metrics（仅本地）",
  serverHits: "命中 / 查询",
  serverKv: "KV 占用",
  serverRunning: "运行中",
  genThroughput: "生成吞吐",
  recentWindow: "近 12s",
  avgSinceStart: "自启动平均",
  sampling: "采样中",
  prefillThroughput: "Prefill 吞吐",
  ttft: "首 token 平均",
  itl: "Token 间隔",
  serverDown: "连不上 /metrics",
  serverNoProfile: "没有可用的本地配置",
  serverRowHint: "切换到该配置",
  serverListHint: "点击任意本地配置，上方统计和下方会话会一起切换",
  serverScopeNote: "服务端统计自 vLLM 启动，包含该配置上的所有会话与工具；客户端为本页所选范围最近 30 轮。吞吐按最近一次采样间隔计算，首 token/间隔为自启动平均。",
  serverLocalOnly: "该配置不是本地 vLLM，不提供 /metrics；命中率以客户端 cache 字段为准",
  inputLabel: "未命中输入",
  cacheWriteLabel: "缓存写入",
  outputLabel: "输出",
  hitHigh: "高",
  hitMid: "中",
  hitLow: "低",
  turnsUnit: "轮",
  tokenIn: "输入",
  tokenCache: "缓存",
  tokenOut: "输出",
  clientReported: "网关已上报 cache 字段",
  gatewayNote: "客户端 cache 字段为 0，服务端命中率见右侧",
};

type Copy = { [K in keyof typeof ZH]: string };

const EN: Copy = {
  title: "Usage Insights",
  subtitle:
    "Token spend, cache hits and daily trends. Client numbers come from local records; server numbers come from vLLM /metrics.",
  refresh: "Refresh",
  loading: "Scanning sessions…",
  exportCsv: "Export CSV",
  exporting: "Exporting…",
  exportDone: "Exported",
  exportFailed: "Export failed",
  exportHint: "Every request across all sessions (filters do not apply)",
  rangeAll: "All",
  range7: "7 days",
  range30: "30 days",
  searchPlaceholder: "Search session, model, profile…",
  allProfiles: "All profiles",
  scopeLabel: "Scope",
  scopeEmptyTitle: "No data for this profile",
  scopeEmptyBody: "The service may be down or no requests exist yet. Switch back to all profiles.",
  allEngines: "All CLIs",
  statPrompt: "Prompt tokens",
  statPromptSub: "input + cache read + cache write",
  statCacheRead: "Cache read (total)",
  cumulativeHit: "Cumulative hit rate",
  unreported: "not reported",
  unreportedHint: "This gateway returned no cache fields; local vLLM needs --enable-prompt-tokens-details",
  statCacheReadSub: "prompt tokens served from prefix cache",
  statOutput: "Output tokens",
  statOutputSub: "tokens generated by the model",
  statHit: "Client cumulative hit rate",
  statHitSub: "only gateway-reported cache tokens",
  statSessions: "Sessions / turns",
  statSessionsSub: "sessions with token records",
  bannerTitle: "This gateway does not report cache_read",
  bannerBody:
    "Local vLLM needs --enable-prompt-tokens-details so the Anthropic endpoint returns cache_read_input_tokens. When a request has no cache fields, the table falls back to the profile-wide server rate from vLLM /metrics, marked SV.",
  serverBadge: "SV",
  serverFallbackHint: "The last 30 turns have no client cache fields; showing the profile-wide vLLM /metrics rate",
  trendTitle: "Last 14 days",
  trendSub: "Bars: prompt tokens (green = cache read); line: hit rate",
  dailyAvg: "Daily avg",
  peakDay: "Peak",
  cacheTitle: "Cache health",
  cacheSub: "Client hits + local vLLM server",
  clientSide: "Client",
  serverSide: "Server",
  cacheDetailsTitle: "How these numbers are measured",
  noServerData: "No server data for this scope",
  noData: "no data",
  clearFilters: "Clear filters",
  live: "Live",
  trendLegendPrompt: "uncached",
  trendLegendCache: "cache read",
  trendLegendHit: "hit rate",
  tableTitle: "Session usage",
  tableSub: "Newest first — click a row for the per-turn breakdown",
  colSession: "Session",
  colModel: "Model",
  colTokens: "Input / cache / output",
  colHit: "Last 30 turns",
  colTurns: "Turns",
  colTime: "Last active",
  emptyTitle: "No usage yet",
  emptyBody: "Run a Claude or Codex session and token stats will appear here.",
  errorPrefix: "Failed to read usage",
  drawerComposition: "Token composition",
  drawerTurns: "Per-turn usage",
  drawerNoTurns: "These records have no usable timestamps.",
  serverTitle: "Server cache",
  serverSub: "vLLM prefix cache · live /metrics (local only)",
  serverHits: "Hits / queries",
  serverKv: "KV usage",
  serverRunning: "Running",
  genThroughput: "Generation",
  recentWindow: "last 12s",
  avgSinceStart: "since start",
  sampling: "sampling",
  prefillThroughput: "Prefill",
  ttft: "Avg TTFT",
  itl: "Avg ITL",
  serverDown: "Cannot reach /metrics",
  serverNoProfile: "No local profile available",
  serverRowHint: "Scope the page to this profile",
  serverListHint: "Pick a local profile to scope the stats and sessions below",
  serverScopeNote: "Server counters run since vLLM started and include every session/tool on this profile; the client rate is the selected scope's last 30 turns. Throughput uses the latest sample interval; TTFT/ITL are averages since start.",
  serverLocalOnly: "This profile is not a local vLLM endpoint; no /metrics — use the client cache fields",
  inputLabel: "Uncached input",
  cacheWriteLabel: "Cache write",
  outputLabel: "Output",
  hitHigh: "high",
  hitMid: "mid",
  hitLow: "low",
  turnsUnit: "turns",
  tokenIn: "In",
  tokenCache: "Cache",
  tokenOut: "Out",
  clientReported: "Gateway reports cache fields",
  gatewayNote: "Client cache fields are 0 — see the server card",
};

function fmtTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  if (n >= 1e9) return (n / 1e9).toFixed(2) + "B";
  if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
  if (n >= 1e3) return (n / 1e3).toFixed(1) + "K";
  return String(Math.round(n));
}

function fmtPercent(v: number): string {
  if (!Number.isFinite(v)) return "0%";
  return (v * 100).toFixed(v >= 0.995 ? 0 : 1) + "%";
}

function fmtRate(value?: number | null): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  if (value >= 1000) return (value / 1000).toFixed(1) + "k";
  if (value >= 100) return value.toFixed(0);
  return value.toFixed(1);
}

function fmtMs(value?: number | null): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  if (value >= 1000) return (value / 1000).toFixed(2) + " s";
  return value.toFixed(0) + " ms";
}

function hitTone(rate: number): "high" | "mid" | "low" {
  if (rate >= 0.8) return "high";
  if (rate >= 0.5) return "mid";
  return "low";
}

function hitColor(rate: number): string {
  const tone = hitTone(rate);
  if (tone === "high") return "#16a34a";
  if (tone === "mid") return "#d97706";
  return "#dc2626";
}

function timeAgo(ts: number, lang: "zh" | "en"): string {
  if (!ts) return "—";
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - ts);
  const zh = lang === "zh";
  if (diff < 60) return zh ? "刚刚" : "just now";
  if (diff < 3600) {
    const m = Math.floor(diff / 60);
    return zh ? m + " 分钟前" : m + "m ago";
  }
  if (diff < 86400) {
    const h = Math.floor(diff / 3600);
    return zh ? h + " 小时前" : h + "h ago";
  }
  const d = Math.floor(diff / 86400);
  if (d < 30) return zh ? d + " 天前" : d + "d ago";
  return new Date(ts * 1000).toLocaleDateString();
}

function recentCache(
  usage: SessionUsage,
  window = 30,
): { rate: number; prompt: number; cache: number; reported: boolean } {
  let prompt = 0;
  let cache = 0;
  let reported = false;
  for (const turn of usage.per_turn.slice(-window)) {
    if (!turn.cache_reported) continue;
    reported = true;
    prompt += turn.input_tokens + turn.cache_creation_tokens + turn.cache_read_tokens;
    cache += turn.cache_read_tokens;
  }
  return { rate: prompt > 0 ? cache / prompt : 0, prompt, cache, reported };
}

function Icon({ name }: { name: "tokens" | "cache" | "output" | "gauge" | "sessions" }) {
  const common = {
    width: 17,
    height: 17,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.8,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
  };
  if (name === "tokens") {
    return (
      <svg {...common}>
        <path d="M4 7h16M4 12h10M4 17h7" />
      </svg>
    );
  }
  if (name === "cache") {
    return (
      <svg {...common}>
        <ellipse cx="12" cy="5.5" rx="7" ry="2.8" />
        <path d="M5 5.5v6c0 1.5 3.1 2.8 7 2.8s7-1.3 7-2.8v-6" />
        <path d="M5 11.5v6c0 1.5 3.1 2.8 7 2.8s7-1.3 7-2.8v-6" />
      </svg>
    );
  }
  if (name === "output") {
    return (
      <svg {...common}>
        <path d="M12 19V5M6 11l6-6 6 6" />
      </svg>
    );
  }
  if (name === "gauge") {
    return (
      <svg {...common}>
        <path d="M4 15a8 8 0 1 1 16 0" />
        <path d="M12 15l4-4" />
        <path d="M4 19h16" />
      </svg>
    );
  }
  return (
    <svg {...common}>
      <rect x="3.5" y="5" width="17" height="14" rx="2.5" />
      <path d="M3.5 10h17M8 15h2M13 15h3" />
    </svg>
  );
}

function StatCard({
  label,
  value,
  sub,
  icon,
  tone,
  meter,
}: {
  label: string;
  value: string;
  sub: string;
  icon: "tokens" | "cache" | "output" | "gauge" | "sessions";
  tone?: "high" | "mid" | "low";
  meter?: number;
}) {
  return (
    <div className={"usage-stat" + (tone ? " tone-" + tone : "")}>
      <div className="usage-stat-head">
        <span>{label}</span>
        <span className="usage-stat-icon">
          <Icon name={icon} />
        </span>
      </div>
      <div className="usage-stat-value">{value}</div>
      <div className="usage-stat-sub">{sub}</div>
      {meter != null && (
        <div className="usage-stat-meter" aria-hidden>
          <i style={{ width: String(Math.max(0, Math.min(1, meter)) * 100) + "%" }} />
        </div>
      )}
    </div>
  );
}

function Ring({
  value,
  size = 112,
  stroke = 11,
  color,
  label,
}: {
  value: number;
  size?: number;
  stroke?: number;
  color: string;
  label?: string;
}) {
  const r = (size - stroke) / 2;
  const c = 2 * Math.PI * r;
  const clamped = Math.max(0, Math.min(1, value));
  return (
    <div className="usage-ring" style={{ width: size, height: size }}>
      <svg width={size} height={size}>
        <circle
          cx={size / 2}
          cy={size / 2}
          r={r}
          fill="none"
          stroke="var(--border)"
          strokeWidth={stroke}
        />
        <circle
          cx={size / 2}
          cy={size / 2}
          r={r}
          fill="none"
          stroke={color}
          strokeWidth={stroke}
          strokeDasharray={String(c * clamped) + " " + String(c)}
          strokeLinecap="round"
          transform={"rotate(-90 " + String(size / 2) + " " + String(size / 2) + ")"}
        />
        <text x="50%" y="49%" textAnchor="middle" className="usage-ring-value">
          {Math.round(clamped * 100) + "%"}
        </text>
        {label && (
          <text x="50%" y="64%" textAnchor="middle" className="usage-ring-label">
            {label}
          </text>
        )}
      </svg>
    </div>
  );
}

interface DayPoint {
  key: string;
  label: string;
  prompt: number;
  cacheRead: number;
  hit: number;
}

function TrendChart({ days }: { days: DayPoint[] }) {
  const W = 720;
  const H = 190;
  const left = 34;
  const right = 14;
  const top = 14;
  const bottom = 26;
  const max = Math.max(1, ...days.map((d) => d.prompt));
  const slot = (W - left - right) / days.length;
  const bw = Math.max(6, slot * 0.58);
  const points = days
    .map((d, i) => {
      const x = left + (i + 0.5) * slot;
      const y = top + (H - top - bottom) * (1 - d.hit);
      return String(x) + "," + String(y);
    })
    .join(" ");
  return (
    <svg viewBox={"0 0 " + String(W) + " " + String(H)} className="usage-trend" role="img">
      {[0, 0.25, 0.5, 0.75, 1].map((g) => (
        <line
          key={g}
          x1={left}
          x2={W - right}
          y1={top + (H - top - bottom) * g}
          y2={top + (H - top - bottom) * g}
          className="usage-grid"
        />
      ))}
      {days.map((d, i) => {
        const x = left + i * slot + (slot - bw) / 2;
        const h = (H - top - bottom) * (d.prompt / max);
        const cached = d.prompt > 0 ? h * (d.cacheRead / d.prompt) : 0;
        return (
          <g key={d.key}>
            <rect
              x={x}
              y={H - bottom - h}
              width={bw}
              height={h}
              rx={3}
              className="usage-bar-uncached"
            >
              <title>{d.label + ": " + fmtTokens(d.prompt) + " prompt"}</title>
            </rect>
            <rect
              x={x}
              y={H - bottom - cached}
              width={bw}
              height={cached}
              rx={3}
              className="usage-bar-cached"
            >
              <title>{d.label + ": " + fmtTokens(d.cacheRead) + " cache read"}</title>
            </rect>
            {i % 2 === 0 && (
              <text x={x + bw / 2} y={H - 8} textAnchor="middle" className="usage-axis">
                {d.label}
              </text>
            )}
          </g>
        );
      })}
      <polyline points={points} className="usage-hit-line" />
      {days.map((d, i) => {
        const x = left + (i + 0.5) * slot;
        const y = top + (H - top - bottom) * (1 - d.hit);
        return <circle key={d.key} cx={x} cy={y} r={2.2} className="usage-hit-dot" />;
      })}
    </svg>
  );
}

function ServerCard({
  profiles,
  profileId,
  onProfileChange,
  compact,
  copy,
}: {
  profiles: ProfileView[];
  profileId: string;
  onProfileChange?: (id: string) => void;
  compact?: boolean;
  copy: Copy;
}) {
  const [stats, setStats] = useState<ServerCacheStats | null>(null);
  const [loading, setLoading] = useState(false);

  const profile = profiles.find((p) => p.id === profileId);
  const isLocal =
    !!profile && /vllm|openai-compatible|openai/.test(profile.provider_type);
  const options = profiles.filter((p) => p.base_url);

  useEffect(() => {
    if (!profileId || !isLocal) return;
    let cancelled = false;
    setStats(null);
    const run = async () => {
      setLoading(true);
      try {
        const next = await api.getServerCache(profileId);
        if (!cancelled) setStats(next);
      } catch (e) {
        if (!cancelled) {
          setStats({
            ok: false,
            message: errorMessage(e),
            endpoint: "",
            hits: 0,
            queries: 0,
            hit_rate: 0,
            kv_usage: 0,
            running: 0,
            prompt_tokens: 0,
            generation_tokens: 0,
            requests: 0,
            prompt_throughput: null,
            generation_throughput: null,
            ttft_ms: null,
            itl_ms: null,
            uptime_secs: null,
            prompt_avg_throughput: null,
            generation_avg_throughput: null,
          });
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    };
    void run();
    const id = window.setInterval(() => void run(), 12000);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [profileId, isLocal]);

  return (
    <section className={"usage-card usage-server-card" + (compact ? " compact" : "")}>
      <div className="usage-card-head">
        <div>
          <h3>{copy.serverTitle}</h3>
          <p>{copy.serverSub}</p>
        </div>
        {onProfileChange && options.length > 0 && (
          <select
            className="usage-select"
            value={profileId}
            onChange={(e) => onProfileChange(e.target.value)}
            aria-label={copy.serverTitle}
          >
            {options.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        )}
      </div>

      {!profileId ? (
        <p className="usage-empty-inline">{copy.serverNoProfile}</p>
      ) : !isLocal ? (
        <p className="usage-empty-inline">{copy.serverLocalOnly}</p>
      ) : stats === null ? (
        <div className="usage-server-loading">
          <div className="usage-spinner" />
          <span>{loading ? copy.loading : ""}</span>
        </div>
      ) : !stats.ok ? (
        <div className="usage-server-down">
          <span className="usage-warn-dot">!</span>
          <div>
            <strong>{copy.serverDown}</strong>
            <p className="mono">{stats.endpoint || profile?.base_url}</p>
            <p className="muted">{stats.message}</p>
          </div>
        </div>
      ) : (
        <>
          <div className="usage-server-body">
          <Ring
            value={stats.hit_rate}
            size={compact ? 96 : 122}
            stroke={compact ? 9 : 11}
            color={hitColor(stats.hit_rate)}
            label={copy.colHit}
          />
          <div className="usage-server-stats">
            <div>
              <span>{copy.serverHits}</span>
              <strong>
                {fmtTokens(stats.hits)} <em>/</em> {fmtTokens(stats.queries)}
              </strong>
            </div>
            <div>
              <span>{copy.serverKv}</span>
              <strong>{fmtPercent(stats.kv_usage)}</strong>
            </div>
            <div>
              <span>{copy.serverRunning}</span>
              <strong>{Math.round(stats.running)}</strong>
            </div>
          </div>
        </div>
          <div className="usage-server-throughput">
            <div>
              <span>
                {copy.genThroughput} · {copy.recentWindow}
              </span>
              <strong>
                {stats.generation_throughput == null
                  ? copy.sampling
                  : fmtRate(stats.generation_throughput) + " "}
                {stats.generation_throughput != null && <em>tok/s</em>}
              </strong>
              <small>
                {copy.avgSinceStart}{" "}
                {stats.generation_avg_throughput == null
                  ? "—"
                  : fmtRate(stats.generation_avg_throughput) + " tok/s"}
              </small>
            </div>
            <div>
              <span>
                {copy.prefillThroughput} · {copy.recentWindow}
              </span>
              <strong>
                {stats.prompt_throughput == null
                  ? copy.sampling
                  : fmtRate(stats.prompt_throughput) + " "}
                {stats.prompt_throughput != null && <em>tok/s</em>}
              </strong>
              <small>
                {copy.avgSinceStart}{" "}
                {stats.prompt_avg_throughput == null
                  ? "—"
                  : fmtRate(stats.prompt_avg_throughput) + " tok/s"}
              </small>
            </div>
            <div>
              <span>{copy.ttft}</span>
              <strong>{fmtMs(stats.ttft_ms)}</strong>
            </div>
            <div>
              <span>{copy.itl}</span>
              <strong>{fmtMs(stats.itl_ms)}</strong>
            </div>
          </div>
        </>
      )}
      <p className="usage-server-scope-note">{copy.serverScopeNote}</p>
    </section>
  );
}

function CacheHealth({
  profiles,
  scopeId,
  statsById,
  onScope,
  totals,
  copy,
}: {
  profiles: ProfileView[];
  scopeId: string;
  statsById: Record<string, ServerCacheStats>;
  onScope: (id: string) => void;
  totals: {
    prompt: number;
    cacheRead: number;
    input: number;
    output: number;
    cacheCreate: number;
    turns: number;
    hit: number;
  };
  copy: Copy;
}) {
  const local = profiles.filter(
    (p) => p.base_url && /vllm|openai-compatible|openai/.test(p.provider_type),
  );
  const selected = scopeId !== "all" ? profiles.find((p) => p.id === scopeId) : null;
  const selectedLocal = !!selected && local.some((p) => p.id === selected.id);
  const stats = selected ? statsById[selected.id] : undefined;
  const mix = [
    { key: "cache", label: copy.tokenCache, value: totals.cacheRead },
    { key: "create", label: copy.cacheWriteLabel, value: totals.cacheCreate },
    { key: "input", label: copy.tokenIn, value: totals.input },
    { key: "output", label: copy.tokenOut, value: totals.output },
  ];
  const mixTotal = Math.max(
    1,
    mix.reduce((sum, item) => sum + item.value, 0),
  );

  return (
    <section className="usage-card usage-cache-card">
      <div className="usage-card-head">
        <div>
          <h3>{copy.cacheTitle}</h3>
          <p>{copy.cacheSub}</p>
        </div>
        <span className="usage-live">
          <i />
          {copy.live}
        </span>
      </div>

      <div className="usage-cache-client">
        <Ring
          value={totals.hit}
          size={92}
          stroke={9}
          color={hitColor(totals.hit)}
          label={copy.clientSide}
        />
        <div className="usage-cache-facts">
          <div>
            <span>{copy.statCacheRead}</span>
            <strong>{fmtTokens(totals.cacheRead)}</strong>
          </div>
          <div>
            <span>{copy.inputLabel}</span>
            <strong>{fmtTokens(totals.input)}</strong>
          </div>
          <div>
            <span>{copy.cumulativeHit}</span>
            <strong>{fmtPercent(totals.hit)}</strong>
          </div>
        </div>
      </div>

      <div className="usage-cache-mix">
        <div className="usage-cache-mix-bar">
          {mix.map((item) =>
            item.value > 0 ? (
              <i
                key={item.key}
                className={item.key}
                style={{ width: (item.value / mixTotal) * 100 + "%" }}
                title={item.label + ": " + fmtTokens(item.value)}
              />
            ) : null,
          )}
        </div>
        <div className="usage-cache-mix-legend">
          {mix.map((item) => (
            <span key={item.key}>
              <i className={item.key} />
              {item.label}
              <b>{fmtTokens(item.value)}</b>
            </span>
          ))}
        </div>
      </div>

      <div className="usage-cache-server">
        <div className="usage-cache-server-head">
          <span>{copy.serverSide}</span>
          <small>{selectedLocal ? selected?.name : "vLLM /metrics"}</small>
        </div>

        {selectedLocal ? (
          stats?.ok ? (
            <div className="usage-cache-server-stats">
              <div>
                <span>{copy.serverHits}</span>
                <strong>{fmtPercent(stats.hit_rate)}</strong>
                <small>
                  {fmtTokens(stats.hits)} / {fmtTokens(stats.queries)}
                </small>
              </div>
              <div>
                <span>{copy.serverKv}</span>
                <strong>{fmtPercent(stats.kv_usage)}</strong>
                <small>
                  {stats.running} {copy.serverRunning}
                </small>
              </div>
              <div>
                <span>{copy.genThroughput}</span>
                <strong>
                  {stats.generation_throughput == null
                    ? copy.sampling
                    : fmtRate(stats.generation_throughput) + " tok/s"}
                </strong>
                <small>{copy.avgSinceStart}</small>
              </div>
              <div>
                <span>{copy.ttft}</span>
                <strong>{fmtMs(stats.ttft_ms)}</strong>
                <small>{copy.itl} {fmtMs(stats.itl_ms)}</small>
              </div>
            </div>
          ) : (
            <p className="usage-empty-inline">
              {stats ? copy.serverDown : copy.noServerData}
            </p>
          )
        ) : selected ? (
          <p className="usage-empty-inline">{copy.serverLocalOnly}</p>
        ) : local.length === 0 ? (
          <p className="usage-empty-inline">{copy.serverNoProfile}</p>
        ) : (
          <div className="usage-server-list">
            {local.map((p) => {
              const s = statsById[p.id];
              const tone = s?.ok ? hitTone(s.hit_rate) : "unreported";
              return (
                <button
                  key={p.id}
                  type="button"
                  className="usage-server-row"
                  onClick={() => onScope(p.id)}
                  title={copy.serverRowHint}
                >
                  <span className="usage-server-name">{p.name}</span>
                  <span className={"usage-server-rate " + tone}>
                    {s?.ok ? fmtPercent(s.hit_rate) : "—"}
                  </span>
                  <span className="usage-server-meta">
                    {s?.ok
                      ? s.generation_throughput == null
                        ? copy.sampling
                        : fmtRate(s.generation_throughput) + " tok/s"
                      : copy.noData}
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>

      <details className="usage-cache-note">
        <summary>{copy.cacheDetailsTitle}</summary>
        <p>{copy.serverScopeNote}</p>
      </details>
    </section>
  );
}

function SessionDrawer({
  row,
  profiles,
  copy,
  lang,
  serverByProfile,
  onClose,
}: {
  row: Row;
  profiles: ProfileView[];
  copy: Copy;
  lang: "zh" | "en";
  serverByProfile: Record<string, ServerCacheStats>;
  onClose: () => void;
}) {
  const { usage, session } = row;
  const all = usage.total_prompt_tokens + usage.output_tokens;
  const recent = recentCache(usage);
  const reported = recent.reported;
  const server = serverByProfile[usage.profile_id];
  const ringValue = reported ? recent.rate : server ? server.hit_rate : 0;
  const ringColor = reported
    ? hitColor(recent.rate)
    : server
      ? hitColor(server.hit_rate)
      : "#94a3b8";
  const ringLabel = reported ? copy.colHit : server ? copy.serverBadge : copy.unreported;
  const segments = [
    { key: "cache", label: copy.statCacheRead, value: usage.cache_read_tokens, cls: "cache" },
    { key: "input", label: copy.inputLabel, value: usage.input_tokens, cls: "input" },
    { key: "create", label: copy.cacheWriteLabel, value: usage.cache_creation_tokens, cls: "create" },
    { key: "output", label: copy.outputLabel, value: usage.output_tokens, cls: "output" },
  ];
  const turns = usage.per_turn.slice(-30);
  const maxTurn = Math.max(
    1,
    ...turns.map((x) => x.input_tokens + x.cache_creation_tokens + x.cache_read_tokens),
  );

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    const previous = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      window.removeEventListener("keydown", onKey);
      document.body.style.overflow = previous;
    };
  }, [onClose]);

  return (
    <div className="usage-drawer-overlay" onClick={onClose}>
      <aside className="usage-drawer" onClick={(e) => e.stopPropagation()}>
        <div className="usage-drawer-head">
          <div>
            <p className="usage-eyebrow">
              {session.profile_name} · {session.engine === "claude" ? "Claude" : "Codex"}
            </p>
            <h2>{session.title || session.preview || usage.session_id.slice(0, 8)}</h2>
          </div>
          <button type="button" className="usage-close" onClick={onClose} aria-label="close">
            ✕
          </button>
        </div>

        <div className="usage-drawer-hero">
          <Ring value={ringValue} size={128} color={ringColor} label={ringLabel} />
          <div className="usage-drawer-kpis">
            <div>
              <span>{copy.statPrompt}</span>
              <strong>{fmtTokens(usage.total_prompt_tokens)}</strong>
            </div>
            <div>
              <span>{copy.statCacheRead}</span>
              <strong>{fmtTokens(usage.cache_read_tokens)}</strong>
            </div>
            <div>
              <span>{copy.statOutput}</span>
              <strong>{fmtTokens(usage.output_tokens)}</strong>
            </div>
            <div>
              <span>{copy.colTurns}</span>
              <strong>{usage.turns}</strong>
            </div>
          </div>
        </div>

        <p className="usage-cumulative">
          {copy.cumulativeHit}{" "}
          <strong>
            {usage.cache_reported ? fmtPercent(usage.cache_hit_rate) : copy.unreported}
          </strong>
          <span>
            {" "}
            · {fmtTokens(usage.cache_read_tokens)} / {fmtTokens(usage.total_prompt_tokens)}
          </span>
        </p>

        <h3 className="usage-drawer-section">{copy.drawerComposition}</h3>
        <div className="usage-composition" aria-hidden>
          {segments.map((s) => (
            <div
              key={s.key}
              className={"usage-comp-seg " + s.cls}
              style={{ width: String(all > 0 ? (s.value / all) * 100 : 0) + "%" }}
              title={s.label + ": " + fmtTokens(s.value)}
            />
          ))}
        </div>
        <div className="usage-legend">
          {segments.map((s) => (
            <span key={s.key}>
              <i className={s.cls} />
              {s.label} <strong>{fmtTokens(s.value)}</strong>
            </span>
          ))}
        </div>

        <h3 className="usage-drawer-section">{copy.drawerTurns}</h3>
        {turns.length === 0 ? (
          <p className="muted">{copy.drawerNoTurns}</p>
        ) : (
          <div className="usage-turn-chart">
            {turns.map((x, i) => {
              const p = x.input_tokens + x.cache_creation_tokens + x.cache_read_tokens;
              const h = Math.max(4, (p / maxTurn) * 100);
              const cached = p > 0 ? x.cache_read_tokens / p : 0;
              const when = x.timestamp ? new Date(x.timestamp * 1000).toLocaleString() : "—";
              return (
                <div
                  key={x.timestamp + "-" + i}
                  className="usage-turn-col"
                  title={when + " · " + fmtTokens(p) + " prompt · " + fmtPercent(cached) + " cache"}
                >
                  <div className="usage-turn-bar" style={{ height: String(h) + "%" }}>
                    <div className="usage-turn-cache" style={{ height: String(cached * 100) + "%" }} />
                  </div>
                </div>
              );
            })}
          </div>
        )}

        <div className="usage-drawer-section">
          <ServerCard profiles={profiles} profileId={usage.profile_id} compact copy={copy} />
        </div>

        {usage.cache_read_tokens === 0 && <p className="usage-gateway-note">{copy.gatewayNote}</p>}
        <p className="usage-drawer-meta">
          {new Date((usage.modified || session.modified) * 1000).toLocaleString()} ·{" "}
          {timeAgo(usage.modified || session.modified, lang)}
        </p>
      </aside>
    </div>
  );
}

export default function UsagePage({ profiles }: Props) {
  const { lang } = useI18n();
  const copy: Copy = lang === "zh" ? ZH : EN;

  const [sessions, setSessions] = useState<Session[] | null>(null);
  const [usage, setUsage] = useState<SessionUsage[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [range, setRange] = useState<"all" | "7d" | "30d">("all");
  const [scopeProfileId, setScopeProfileId] = useState("all");
  const [engineFilter, setEngineFilter] = useState("all");
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<Row | null>(null);
  const [exporting, setExporting] = useState(false);
  const [exportNote, setExportNote] = useState<{ text: string; ok: boolean } | null>(null);
  const loadSeq = useRef(0);

  const load = useCallback(async (showLoading = false) => {
    const seq = ++loadSeq.current;
    if (showLoading) setLoading(true);
    try {
      const [nextSessions, nextUsage] = await Promise.all([
        api.listSessions(),
        api.listSessionUsage(),
      ]);
      if (seq !== loadSeq.current) return;
      setSessions(nextSessions);
      setUsage(nextUsage);
      setError(null);
    } catch (e) {
      if (seq === loadSeq.current) setError(errorMessage(e));
    } finally {
      if (seq === loadSeq.current) setLoading(false);
    }
  }, []);

  const exportCsv = useCallback(async () => {
    try {
      const path = await save({
        defaultPath: "agent-switch-usage.csv",
        filters: [{ name: "CSV", extensions: ["csv"] }],
      });
      if (!path) return;
      setExporting(true);
      const result = await api.exportUsageCsv(path);
      setExportNote({
        text: copy.exportDone + " " + result.rows + " rows · " + result.path,
        ok: true,
      });
    } catch (e) {
      setExportNote({ text: copy.exportFailed + ": " + errorMessage(e), ok: false });
    } finally {
      setExporting(false);
    }
  }, [copy.exportDone, copy.exportFailed]);

  useEffect(() => {
    void load(true);
    const id = window.setInterval(() => void load(false), 12000);
    return () => window.clearInterval(id);
  }, [load]);

  const rows = useMemo<Row[]>(() => {
    if (!sessions || !usage) return [];
    const byId = new Map(sessions.map((s) => [s.session_id, s]));
    const out: Row[] = [];
    for (const u of usage) {
      const s = byId.get(u.session_id);
      if (s) out.push({ session: s, usage: u });
    }
    return out;
  }, [sessions, usage]);

  const dataProfileIds = useMemo(
    () => new Set(rows.map((r) => r.usage.profile_id)),
    [rows],
  );
  const scopeOptions = useMemo(
    () => profiles.filter((p) => dataProfileIds.has(p.id)),
    [profiles, dataProfileIds],
  );

  useEffect(() => {
    if (scopeProfileId !== "all" && !scopeOptions.some((p) => p.id === scopeProfileId)) {
      setScopeProfileId("all");
    }
  }, [scopeOptions, scopeProfileId]);

  const filtered = useMemo(() => {
    const now = Math.floor(Date.now() / 1000);
    const q = search.trim().toLowerCase();
    return rows
      .filter(({ session, usage: u }) => {
        if (scopeProfileId !== "all" && u.profile_id !== scopeProfileId) return false;
        if (engineFilter !== "all" && u.engine !== engineFilter) return false;
        if (range !== "all") {
          const days = range === "7d" ? 7 : 30;
          if ((u.modified || session.modified) < now - days * 86400) return false;
        }
        if (q) {
          const hay = (
            (session.title ?? "") +
            " " +
            session.preview +
            " " +
            session.profile_name +
            " " +
            u.model +
            " " +
            u.session_id
          ).toLowerCase();
          if (!hay.includes(q)) return false;
        }
        return true;
      })
      .sort(
        (a, b) =>
          (b.usage.modified || b.session.modified) - (a.usage.modified || a.session.modified),
      );
  }, [rows, scopeProfileId, engineFilter, range, search]);

  const totals = useMemo(() => {
    let prompt = 0;
    let cacheRead = 0;
    let input = 0;
    let output = 0;
    let cacheCreate = 0;
    let turns = 0;
    for (const { usage: u } of filtered) {
      prompt += u.total_prompt_tokens;
      cacheRead += u.cache_read_tokens;
      input += u.input_tokens;
      output += u.output_tokens;
      cacheCreate += u.cache_creation_tokens;
      turns += u.turns;
    }
    return {
      prompt,
      cacheRead,
      input,
      output,
      cacheCreate,
      turns,
      hit: prompt > 0 ? cacheRead / prompt : 0,
    };
  }, [filtered]);

  const days = useMemo<DayPoint[]>(() => {
    const list: DayPoint[] = [];
    const now = new Date();
    for (let i = 13; i >= 0; i--) {
      const d = new Date(now);
      d.setDate(now.getDate() - i);
      d.setHours(0, 0, 0, 0);
      list.push({
        key: d.getFullYear() + "-" + (d.getMonth() + 1) + "-" + d.getDate(),
        label: d.getMonth() + 1 + "/" + d.getDate(),
        prompt: 0,
        cacheRead: 0,
        hit: 0,
      });
    }
    const index = new Map(list.map((d, i) => [d.key, i]));
    for (const { usage: u } of filtered) {
      for (const turn of u.per_turn) {
        if (!turn.timestamp) continue;
        const d = new Date(turn.timestamp * 1000);
        const key = d.getFullYear() + "-" + (d.getMonth() + 1) + "-" + d.getDate();
        const i = index.get(key);
        if (i === undefined) continue;
        list[i].prompt += turn.input_tokens + turn.cache_creation_tokens + turn.cache_read_tokens;
        list[i].cacheRead += turn.cache_read_tokens;
      }
    }
    for (const d of list) {
      d.hit = d.prompt > 0 ? d.cacheRead / d.prompt : 0;
    }
    return list;
  }, [filtered]);

  const localProfileIds = useMemo(() => {
    return profiles
      .filter(
        (p) => p.base_url && /vllm|openai-compatible|openai/.test(p.provider_type),
      )
      .map((p) => p.id)
      .sort();
  }, [profiles]);
  const localProfileKey = localProfileIds.join(",");
  const [serverByProfile, setServerByProfile] = useState<Record<string, ServerCacheStats>>({});

  useEffect(() => {
    if (!localProfileKey) return;
    let cancelled = false;
    const ids = localProfileKey.split(",");
    const run = async () => {
      const entries = await Promise.all(
        ids.map(async (id) => {
          try {
            return [id, await api.getServerCache(id)] as const;
          } catch {
            return [id, null] as const;
          }
        }),
      );
      if (cancelled) return;
      const next: Record<string, ServerCacheStats> = {};
      for (const [id, stats] of entries) {
        if (stats?.ok && stats.queries > 0) next[id] = stats;
      }
      setServerByProfile(next);
    };
    void run();
    const timer = window.setInterval(() => void run(), 12000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [localProfileKey]);

  useEffect(() => {
    if (!selected) return;
    const next = rows.find((r) => r.usage.session_id === selected.usage.session_id);
    if (next) setSelected(next);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rows]);

  const showGatewayBanner = filtered.length > 0 && totals.cacheRead === 0;
  const trendSummary = useMemo(() => {
    let sum = 0;
    let peak = days[0] ?? { label: "—", prompt: 0 };
    for (const day of days) {
      sum += day.prompt;
      if (day.prompt > peak.prompt) peak = day;
    }
    return { avg: days.length > 0 ? sum / days.length : 0, peak };
  }, [days]);
  const filtersActive =
    scopeProfileId !== "all" ||
    engineFilter !== "all" ||
    range !== "all" ||
    search.trim() !== "";
  const clearFilters = () => {
    setScopeProfileId("all");
    setEngineFilter("all");
    setRange("all");
    setSearch("");
  };

  return (
    <div className="usage-page">
      <div className="usage-header">
        <div>
          <p className="usage-eyebrow">Agent Switch</p>
          <h1>{copy.title}</h1>
          <p className="usage-subtitle">{copy.subtitle}</p>
        </div>
        <div className="usage-toolbar">
          <label className="usage-scope">
            <span>{copy.scopeLabel}</span>
            <select
              className="usage-select"
              value={scopeProfileId}
              onChange={(e) => setScopeProfileId(e.target.value)}
            >
              <option value="all">{copy.allProfiles}</option>
              {scopeOptions.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
          </label>
          <div className="usage-range" role="group">
            {(["all", "7d", "30d"] as const).map((r) => (
              <button
                key={r}
                type="button"
                className={range === r ? "active" : ""}
                onClick={() => setRange(r)}
              >
                {r === "all" ? copy.rangeAll : r === "7d" ? copy.range7 : copy.range30}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="btn secondary small"
            onClick={() => void exportCsv()}
            disabled={exporting}
            title={copy.exportHint}
          >
            {exporting ? copy.exporting : copy.exportCsv}
          </button>
          <button
            type="button"
            className="btn secondary small"
            onClick={() => void load(true)}
            disabled={loading}
          >
            {loading ? copy.loading : copy.refresh}
          </button>
        </div>
      </div>

      {error && (
        <div className="usage-error">
          {copy.errorPrefix}: {error}
        </div>
      )}

      {exportNote && (
        <div className={"usage-export-note" + (exportNote.ok ? "" : " error")}>
          <span>{exportNote.text}</span>
          <button type="button" onClick={() => setExportNote(null)} aria-label="dismiss">
            ✕
          </button>
        </div>
      )}

      {showGatewayBanner && (
        <div className="usage-banner">
          <div className="usage-banner-icon">i</div>
          <div>
            <strong>{copy.bannerTitle}</strong>
            <p>{copy.bannerBody}</p>
          </div>
        </div>
      )}

      <div className="usage-stats-grid">
        <StatCard
          label={copy.statPrompt}
          value={fmtTokens(totals.prompt)}
          sub={`${copy.inputLabel} ${fmtTokens(totals.input)} · ${copy.statCacheRead} ${fmtTokens(totals.cacheRead)}`}
          icon="tokens"
        />
        <StatCard
          label={copy.statHit}
          value={fmtPercent(totals.hit)}
          sub={`${copy.statCacheRead} ${fmtTokens(totals.cacheRead)}`}
          icon="gauge"
          tone={hitTone(totals.hit)}
          meter={totals.hit}
        />
        <StatCard
          label={copy.statOutput}
          value={fmtTokens(totals.output)}
          sub={copy.statOutputSub}
          icon="output"
        />
        <StatCard
          label={copy.statSessions}
          value={String(filtered.length)}
          sub={`${totals.turns} ${copy.turnsUnit}`}
          icon="sessions"
        />
      </div>

      <div className="usage-main-grid">
        <section className="usage-card usage-trend-card">
          <div className="usage-card-head">
            <div>
              <h3>{copy.trendTitle}</h3>
              <p>{copy.trendSub}</p>
            </div>
            <div className="usage-legend-inline">
              <span>
                <i className="uncached" />
                {copy.trendLegendPrompt}
              </span>
              <span>
                <i className="cached" />
                {copy.trendLegendCache}
              </span>
              <span>
                <i className="line" />
                {copy.trendLegendHit}
              </span>
            </div>
          </div>
          <div className="usage-chart-facts">
            <span>
              <em>{copy.dailyAvg}</em>
              <strong>{fmtTokens(trendSummary.avg)}</strong>
            </span>
            <span>
              <em>{copy.peakDay}</em>
              <strong>{trendSummary.peak.label}</strong>
              <small>{fmtTokens(trendSummary.peak.prompt)}</small>
            </span>
          </div>
          <TrendChart days={days} />
        </section>

        <CacheHealth
          profiles={scopeOptions}
          scopeId={scopeProfileId}
          statsById={serverByProfile}
          onScope={setScopeProfileId}
          totals={totals}
          copy={copy}
        />
      </div>

      <section className="usage-card usage-table-card">
        <div className="usage-card-head usage-table-head">
          <div>
            <div className="usage-table-title">
              <h3>{copy.tableTitle}</h3>
              <span className="usage-count">{filtered.length}</span>
            </div>
            <p>{copy.tableSub}</p>
          </div>
          <div className="usage-filters">
            <input
              className="usage-search"
              placeholder={copy.searchPlaceholder}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
            <select
              className="usage-select"
              value={engineFilter}
              onChange={(e) => setEngineFilter(e.target.value)}
            >
              <option value="all">{copy.allEngines}</option>
              <option value="claude">Claude</option>
              <option value="codex">Codex</option>
            </select>
            {filtersActive && (
              <button type="button" className="usage-clear" onClick={clearFilters}>
                {copy.clearFilters}
              </button>
            )}
          </div>
        </div>

        {usage === null ? (
          <div className="usage-skeleton">
            {[0, 1, 2, 3, 4].map((i) => (
              <div key={i} className="usage-skeleton-row" />
            ))}
          </div>
        ) : filtered.length === 0 ? (
          <div className="usage-empty">
            <div className="usage-empty-icon">
              <Icon name="cache" />
            </div>
            <strong>
              {scopeProfileId !== "all" ? copy.scopeEmptyTitle : copy.emptyTitle}
            </strong>
            <p>{scopeProfileId !== "all" ? copy.scopeEmptyBody : copy.emptyBody}</p>
            {scopeProfileId !== "all" && (
              <button
                type="button"
                className="btn primary small"
                onClick={() => setScopeProfileId("all")}
              >
                {copy.allProfiles}
              </button>
            )}
          </div>
        ) : (
          <div className="usage-table-wrap">
            <table className="usage-table">
              <thead>
                <tr>
                  <th>{copy.colSession}</th>
                  <th>{copy.colModel}</th>
                  <th className="num">{copy.colTokens}</th>
                  <th>{copy.colHit}</th>
                  <th className="num">{copy.colTurns}</th>
                  <th>{copy.colTime}</th>
                </tr>
              </thead>
              <tbody>
                {filtered.map(({ session, usage: u }) => {
                  const server = serverByProfile[u.profile_id];
                  const recent = recentCache(u);
                  const unreported = !recent.reported && server === undefined;
                  const useServer =
                    server !== undefined && (!recent.reported || recent.prompt === 0);
                  const hitRate = useServer && server ? server.hit_rate : recent.rate;
                  const tone = hitTone(hitRate);
                  return (
                    <tr
                      key={u.session_id}
                      tabIndex={0}
                      onClick={() => setSelected({ session, usage: u })}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          setSelected({ session, usage: u });
                        }
                      }}
                    >
                      <td>
                        <div className="usage-session-cell">
                          <span className={"usage-dot " + session.engine} />
                          <div>
                            <strong>
                              {session.title || session.preview || u.session_id.slice(0, 8)}
                            </strong>
                            <span>
                              {session.profile_name} ·{" "}
                              {session.engine === "claude" ? "Claude" : "Codex"}
                            </span>
                          </div>
                        </div>
                      </td>
                      <td>
                        <span className="usage-model" title={u.model || session.profile_name}>
                          {u.model || "—"}
                        </span>
                      </td>
                      <td className="num">
                        <div className="usage-token-trio">
                          <span>
                            <em>{copy.tokenIn}</em>
                            <b>{fmtTokens(u.input_tokens)}</b>
                          </span>
                          <span>
                            <em>{copy.tokenCache}</em>
                            <b>{fmtTokens(u.cache_read_tokens)}</b>
                          </span>
                          <span>
                            <em>{copy.tokenOut}</em>
                            <b>{fmtTokens(u.output_tokens)}</b>
                          </span>
                        </div>
                      </td>
                      <td>
                        <span
                          className={"usage-hit-badge " + (unreported ? "unreported" : tone)}
                          title={
                            unreported
                              ? copy.unreportedHint
                              : useServer
                                ? copy.serverFallbackHint
                                : undefined
                          }
                        >
                          <i />
                          {unreported ? copy.unreported : fmtPercent(hitRate)}
                          {useServer && <em className="usage-hit-sv">{copy.serverBadge}</em>}
                        </span>
                      </td>
                      <td className="num">{u.turns}</td>
                      <td>
                        <span className="usage-time">
                          {timeAgo(u.modified || session.modified, lang)}
                        </span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {selected && (
        <SessionDrawer
          row={selected}
          profiles={profiles}
          copy={copy}
          lang={lang}
          serverByProfile={serverByProfile}
          onClose={() => setSelected(null)}
        />
      )}
    </div>
  );
}

