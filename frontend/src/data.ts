import { invoke } from '@tauri-apps/api/core'
import { useCallback, useEffect, useRef, useState } from 'react'
import { query, timezone } from './domain'
import type {
  Activity, CostReport, CurrentAccount, Daily, Heatmap, Health, Hourly, LiveSpeedSummary, Platform,
  PlatformFilter, Preferences, Query, QuotaStatus, RequestCursor, RequestDetail,
  Requests, SourceSnapshot, SourceSync,
} from './domain'

export const isDesktop = () => '__TAURI_INTERNALS__' in window
export const LIVE_TPS_INTERVAL_MS = 250

function call<T>(command: string, arguments_?: Record<string, unknown>): Promise<T> {
  if (!isDesktop()) return Promise.reject(new Error('请通过 TFLow 桌面窗口查看本机数据。'))
  return invoke<T>(command, arguments_)
}

export const api = {
  appearance: () => call<Preferences>('appearance'),
  saveAppearance: (preferences: Preferences) => call<void>('save_appearance', { preferences }),
  hourly: (query: Query) => call<Hourly>('hourly', { query }),
  heatmap: (query: Query) => call<Heatmap>('heatmap', { query }),
  daily: (query: Query, date?: string) =>
    call<Daily>('daily', date ? { query, date } : { query, period: 'today' }),
  cost: (query: Query, startMs?: number) => call<CostReport>('cost', { query, startMs }),
  activity: (query: Query, seconds = 30) => call<Activity>('activity', { query, seconds }),
  liveSpeedSummary: (query: Query) => call<LiveSpeedSummary>('live_speed_summary', { query }),
  health: (query: Query) => call<Health>('health', { query, limit: 20 }),
  requests: (query: Query, cursor?: RequestCursor) => call<Requests>('requests', { query, cursor, limit: 15 }),
  requestDetail: (platform: Platform, key: string) =>
    call<RequestDetail | null>('request_detail', { platform, key }),
  quotas: (selection: PlatformFilter = 'all') => Promise.all(
    (selection === 'all' ? ['codex', 'antigravity'] : [selection]).map(platform =>
      call<QuotaStatus>('quota', { platform }),
    ),
  ),
  refreshQuota: (platform: Platform) => call<QuotaStatus>('refresh_quota', { platform }),
  account: (platform: Platform) => call<CurrentAccount | null>('account', { platform }),
  sources: () => call<SourceSnapshot[]>('sources'),
  sync: (platform: Platform) => call<SourceSync>('sync_source', { platform }),
}

export function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : String(error)
}

export async function dailyWithCost(platform: PlatformFilter, date?: string, model?: string) {
  const filter = query(platform, Date.now(), model)
  const daily = await api.daily(filter, date)
  const cost = daily.start_ms < daily.end_ms
    ? await api.cost({ ...filter, end_ms: daily.end_ms }, daily.start_ms).then(
      report => ({ report, error: '' }),
      error => ({ report: undefined, error: errorMessage(error) }),
    )
    : { report: undefined, error: '' }
  return { daily, cost: cost.report, costError: cost.error }
}

interface HeatmapCacheEntry {
  key: string
  data?: Heatmap
  updatedAt: number
  request?: Promise<Heatmap>
}

const heatmapCache = new Map<PlatformFilter, HeatmapCacheEntry>()
const heatmapKey = (platform: PlatformFilter, day: string) => `annual:${platform}:${timezone}:${day}`

export function loadUsageHeatmap(platform: PlatformFilter, day: string): Promise<Heatmap> {
  const key = heatmapKey(platform, day)
  const previous = heatmapCache.get(platform)
  const entry: HeatmapCacheEntry = previous?.key === key ? previous : { key, updatedAt: 0 }
  if (entry !== previous) heatmapCache.set(platform, entry)
  if (entry.request) return entry.request
  if (entry.data && Date.now() - entry.updatedAt < 10_000) return Promise.resolve(entry.data)
  entry.request = api.heatmap(query(platform)).then(data => {
    entry.data = data
    entry.updatedAt = Date.now()
    return data
  }).finally(() => { entry.request = undefined })
  return entry.request
}

export function useUsageHeatmap(platform: PlatformFilter, day: string) {
  const key = heatmapKey(platform, day)
  const cached = heatmapCache.get(platform)
  return useResource(key, () => loadUsageHeatmap(platform, day), {
    interval: 40_000, cachedData: cached?.key === key ? cached.data : undefined,
  })
}

interface ResourceState<T> {
  key: string
  data?: T
  error: string
  pending: boolean
}

export function useResource<T>(key: string, load: () => Promise<T>, options: {
  interval?: number
  revision?: number
  enabled?: boolean
  cachedData?: T
} = {}) {
  const { interval, revision = 0, enabled = true, cachedData } = options
  const [retries, setRetries] = useState(0)
  const [state, setState] = useState<ResourceState<T>>({ key, error: '', pending: enabled })
  const latest = useRef(load)
  useEffect(() => { latest.current = load }, [load])
  const reload = useCallback(() => setRetries(count => count + 1), [])

  useEffect(() => {
    if (!enabled) return
    let running = false
    let abandoned = false
    const fetch = async (initial = false) => {
      if (running || abandoned || (!initial && document.hidden)) return
      running = true
      if (initial) {
        setState(previous => ({ key, data: previous.key === key ? previous.data : undefined, error: '', pending: true }))
      }
      try {
        const data = await latest.current()
        if (!abandoned) setState({ key, data, error: '', pending: false })
      } catch (error) {
        if (!abandoned) setState(previous => ({
          key, data: previous.key === key ? previous.data : undefined, error: errorMessage(error), pending: false,
        }))
      } finally {
        running = false
      }
    }
    void fetch(true)
    const timer = interval && window.setInterval(() => void fetch(), interval)
    return () => {
      abandoned = true
      if (timer) clearInterval(timer)
    }
  }, [key, interval, revision, retries, enabled])

  const current = enabled && state.key === key ? state : { data: undefined, error: '', pending: enabled }
  const { data = enabled ? cachedData : undefined, error, pending } = current
  return { data, error, pending, reload }
}
