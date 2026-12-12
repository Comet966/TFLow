import { listen } from '@tauri-apps/api/event'
import { Activity, ChartNoAxesColumnIncreasing, DollarSign, House, Settings } from 'lucide-react'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { CSSProperties } from 'react'
import { createRoot } from 'react-dom/client'
import { ActivityPage } from './activity-page'
import { paletteById } from './charts'
import { AppMark, PlatformMenu } from './components'
import { api, errorMessage, isDesktop, loadUsageHeatmap, useResource } from './data'
import { defaultPreferences, localDay, providerShort } from './domain'
import type { PlatformFilter, Preferences, SourceProgress } from './domain'
import { Quotas } from './quota-page'
import { SettingsPage } from './settings-page'
import { Overview, Usage } from './usage-pages'
import './style.css'

const pages = [
  { id: 'overview', label: '总览', Icon: House },
  { id: 'usage', label: '用量', Icon: ChartNoAxesColumnIncreasing },
  { id: 'quota', label: '额度', Icon: DollarSign },
  { id: 'activity', label: '活动', Icon: Activity },
  { id: 'settings', label: '设置', Icon: Settings },
] as const
type Page = typeof pages[number]['id']

function useAppearance() {
  const [prefs, setPrefs] = useState(defaultPreferences)
  const [loadIssue, setLoadIssue] = useState('')
  const [saveIssue, setSaveIssue] = useState('')
  const [ready, setReady] = useState(false)
  const [loadAttempt, retryLoad] = useState(0)
  const [saving, setSaving] = useState(false)
  const [systemDark, setSystemDark] = useState(() => matchMedia('(prefers-color-scheme: dark)').matches)
  const current = useRef(defaultPreferences)
  const saved = useRef(defaultPreferences)
  const version = useRef(0)
  const queue = useRef(Promise.resolve())

  useEffect(() => {
    const scheme = matchMedia('(prefers-color-scheme: dark)')
    const change = () => setSystemDark(scheme.matches)
    scheme.addEventListener('change', change)
    return () => scheme.removeEventListener('change', change)
  }, [])

  useEffect(() => {
    if (!isDesktop()) return
    let disposed = false
    setLoadIssue('')
    void api.appearance().then(result => {
      if (disposed) return
      current.current = { ...defaultPreferences, ...result }
      saved.current = current.current
      setPrefs(current.current)
      setReady(true)
    }).catch(error => { if (!disposed) setLoadIssue(errorMessage(error)) })
    return () => { disposed = true }
  }, [loadAttempt])

  useLayoutEffect(() => {
    const root = document.documentElement
    const palette = paletteById(prefs.chart_palette)
    root.dataset.theme = prefs.theme === 'system' ? systemDark ? 'dark' : 'light' : prefs.theme
    root.dataset.font = prefs.font
    root.dataset.palette = palette.id
    root.style.setProperty('--palette-primary', palette.colors[0])
    root.style.setProperty('--palette-tint', palette.tint)
  }, [prefs.theme, prefs.font, prefs.chart_palette, systemDark])

  const update = (patch: Partial<Preferences>) => {
    if (!ready) return
    const next = { ...current.current, ...patch }
    const writeVersion = ++version.current
    current.current = next
    setPrefs(next)
    setSaveIssue('')
    setSaving(true)
    queue.current = queue.current.then(async () => {
      try {
        await api.saveAppearance(next)
        saved.current = next
      } catch (error) {
        if (version.current === writeVersion) {
          current.current = saved.current
          setPrefs(saved.current)
          setSaveIssue(errorMessage(error))
        }
      } finally {
        if (version.current === writeVersion) setSaving(false)
      }
    })
  }

  return { prefs, update, ready, loadIssue, saveIssue, saving, reload: () => retryLoad(value => value + 1) }
}

function App() {
  const [{ page, direction }, setNavigation] = useState<{ page: Page; direction: 'up' | 'down' }>({
    page: 'overview', direction: 'down',
  })
  const [selection, setSelection] = useState<PlatformFilter>('all')
  const [quotaRevision, setQuotaRevision] = useState(0)
  const [sourceRevision, setSourceRevision] = useState(0)
  const [now, setNow] = useState(Date.now)
  const [activeImport, setActiveImport] = useState(false)
  const appearance = useAppearance()
  const { prefs } = appearance
  const content = useRef<HTMLDivElement>(null)
  const navigation = useRef<HTMLElement>(null)
  const navMarker = useRef<HTMLSpanElement>(null)
  const previousScroll = useRef<Partial<Record<Page, number>>>({})
  const platform = prefs.visible_platforms === 'all' ? selection : prefs.visible_platforms

  const quotas = useResource(`quota:${prefs.visible_platforms}`, () => api.quotas(prefs.visible_platforms), {
    revision: quotaRevision, interval: 45_000,
  })
  const sources = useResource('sources', api.sources, {
    interval: page === 'settings' || activeImport ? 4500 : 20_000,
    revision: sourceRevision,
    enabled: page === 'settings' || page === 'overview',
  })

  useLayoutEffect(() => {
    if (content.current) content.current.scrollTop = page === 'usage' ? 0 : previousScroll.current[page] ?? 0
  }, [page])

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 10_000)
    return () => clearInterval(timer)
  }, [])

  useEffect(() => {
    if (!isDesktop()) return
    let stopped = false
    let debounce: number | undefined
    const imports = new Set<string>()
    const unlisten = [
      listen('agent-usage://quota', () => { if (!stopped) setQuotaRevision(value => value + 1) }),
      listen<{ platform: string; running: boolean; progress: SourceProgress | null }>('agent-usage://source', event => {
        if (stopped) return
        const { platform, running, progress } = event.payload
        const wasImporting = imports.size > 0
        if (running) {
          if (!progress?.initial_import) return
          imports.add(platform)
        } else if (imports.delete(platform)) {
          clearTimeout(debounce)
          debounce = window.setTimeout(() => setSourceRevision(value => value + 1), 300)
        }
        const importing = imports.size > 0
        if (importing !== wasImporting) setActiveImport(importing)
      }),
    ]
    return () => {
      stopped = true
      clearTimeout(debounce)
      for (const remove of unlisten) void remove.then(call => call()).catch(() => {})
    }
  }, [])

  const currentIndex = pages.findIndex(item => item.id === page)
  const prefetchUsage = () => {
    if (page !== 'usage' && isDesktop()) void loadUsageHeatmap(platform, localDay()).catch(() => {})
  }
  const choosePage = (next: Page) => {
    if (next === page) return
    if (content.current) previousScroll.current[page] = content.current.scrollTop
    if (next === 'usage') setNow(Date.now())
    const target = navigation.current?.querySelector<HTMLButtonElement>(`[data-page="${next}"]`)
    const marker = navMarker.current
    // A quick reversal can happen while the bar is still between rows.
    const goingDown = target && marker
      ? target.offsetTop + target.offsetHeight / 2 > marker.offsetTop + marker.offsetHeight / 2
      : pages.findIndex(item => item.id === next) > currentIndex
    setNavigation({ page: next, direction: goingDown ? 'down' : 'up' })
  }

  const current = pages[currentIndex]!
  const Icon = current.Icon
  return <div className="app" data-native-title={!navigator.platform.startsWith('Mac')}>
    <div className="titlebar" data-tauri-drag-region aria-hidden="true" />
    <aside className="sidebar">
      <div className="app-brand"><AppMark /><span>TFLow</span></div>
      <nav className="pill-nav" aria-label="主导航" ref={navigation} data-direction={direction}
        style={{ '--nav-index': currentIndex } as CSSProperties}>
        <span className="nav-indicator" aria-hidden="true" />
        {pages.map(({ id, Icon, label }) => <button type="button" key={id} className="nav-item" data-page={id}
          onPointerEnter={id === 'usage' ? prefetchUsage : undefined} onFocus={id === 'usage' ? prefetchUsage : undefined}
          aria-current={id === page ? 'page' : undefined} onClick={() => choosePage(id)}>
          <Icon size={17} strokeWidth={1.8} /><span>{label}</span>
        </button>)}
        <span className="nav-marker" ref={navMarker} aria-hidden="true" />
      </nav>
    </aside>
    <main className="content" ref={content}>
      <div className="page-shell" data-page={page}>
        <header className="page-header">
          <h1>{page === 'overview' ? (platform === 'all' ? 'ALL' : providerShort[platform]) : <><Icon size={21} />{current.label}</>}</h1>
          {page !== 'settings' && prefs.visible_platforms === 'all' && <PlatformMenu selection={platform} onChange={setSelection} />}
        </header>
        {!isDesktop() && <div className="load-message" role="status">在终端运行 <code>npm run desktop</code>，通过桌面窗口查看本机用量。</div>}
        {isDesktop() && <>
          {activeImport && <div className="import-status" role="status">正在导入本机历史用量…</div>}
          {page === 'overview' && <Overview platform={platform} palette={prefs.chart_palette} quotas={quotas.data}
            sources={sources.data} now={now} onQuota={() => choosePage('quota')} onActivity={() => choosePage('activity')}
            onSources={() => choosePage('settings')} />}
          {page === 'usage' && <Usage platform={platform} palette={prefs.chart_palette} now={now} />}
          {page === 'quota' && <Quotas platform={platform} now={now} resource={quotas} />}
          {page === 'activity' && <ActivityPage platform={platform} palette={prefs.chart_palette} />}
          {page === 'settings' && <SettingsPage prefs={prefs} onChange={appearance.update} ready={appearance.ready}
            loadError={appearance.loadIssue} saveError={appearance.saveIssue} reloadPreferences={appearance.reload}
            sources={sources} saving={appearance.saving} />}
        </>}
      </div>
    </main>
  </div>
}

createRoot(document.getElementById('root')!).render(<App />)
