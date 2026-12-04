import { Check, Database, Eye, Monitor, Moon, Palette, RefreshCw, Settings2, Sun, Type } from 'lucide-react'
import { useState } from 'react'
import { palettes } from './charts'
import { Brand, Details, Empty, GlideSelect, ResourceFeedback, Section } from './components'
import { api, errorMessage, useResource } from './data'
import { calendarLabel, fullNumber, platforms, provider, providerShort, timeLabel } from './domain'
import type { DashboardFont, Platform, Preferences, SourceSnapshot, Theme } from './domain'

const themes = [
  { value: 'light', label: '亮色', Icon: Sun },
  { value: 'dark', label: '暗色', Icon: Moon },
  { value: 'system', label: '跟随系统', Icon: Monitor },
] as const
const fonts: { value: DashboardFont; text: string }[] = [
  { value: 'system', text: '系统默认' }, { value: 'pingfang', text: '苹方' }, { value: 'songti', text: '宋体' },
  { value: 'inter', text: 'Inter' }, { value: 'helvetica', text: 'Helvetica Neue' },
  { value: 'georgia', text: 'Georgia' }, { value: 'comic_sans', text: 'Comic Sans MS' },
]

export function SettingsPage({ prefs, onChange, ready, loadError, saveError, reloadPreferences, sources, saving }: {
  prefs: Preferences
  onChange: (change: Partial<Preferences>) => void
  ready: boolean
  loadError: string
  saveError: string
  reloadPreferences: () => void
  sources: ReturnType<typeof useResource<SourceSnapshot[]>>
  saving: boolean
}) {
  const choosePlatform = (platform: Platform) => {
    const selected = prefs.visible_platforms
    const next = selected === 'all' ? platforms.find(item => item !== platform)! : 'all'
    if (selected !== platform) onChange({ visible_platforms: next })
  }

  return <div className="settings-stack" aria-busy={saving || (!ready && !loadError)}>
    <ResourceFeedback error={loadError} pending={!ready} hasData={ready} reload={reloadPreferences} />
    {saveError && <div className="load-message" role="alert">设置保存失败。{saveError}</div>}
    {ready && <Section title="外观" icon={<Settings2 size={15} />} className="settings-panel">
      <div className="settings-row">
        <div className="setting-label"><Sun size={15} />主题</div>
        <div className="theme-options" role="group" aria-label="主题">
          {themes.map(theme => <button type="button" key={theme.value} className="theme-option" aria-pressed={prefs.theme === theme.value}
            onClick={() => onChange({ theme: theme.value as Theme })}>
            <span className={`theme-sample ${theme.value}`}><i /><i /><i /></span>
            <span className="theme-option-label"><theme.Icon size={12} />{theme.label}{prefs.theme === theme.value && <Check size={12} />}</span>
          </button>)}
        </div>
      </div>
      <div className="settings-row">
        <div className="setting-label"><Palette size={15} />配色</div>
        <div className="palette-options" role="group" aria-label="界面与图表配色">
          {palettes.map(item => <button key={item.id} className="palette-button" type="button"
            aria-label={item.label} aria-pressed={prefs.chart_palette === item.id} title={item.label}
            onClick={() => onChange({ chart_palette: item.id })}>
            <span className="palette-swatch" style={{
              background: `conic-gradient(${item.colors[0]} 0deg 90deg, ${item.colors[1]} 90deg 180deg, ${item.colors[2]} 180deg 270deg, ${item.tint} 270deg 360deg)`,
            }} />
          </button>)}
        </div>
      </div>
      <div className="settings-row">
        <div className="setting-label"><Type size={15} />字体</div>
        <div className="font-control">
          <GlideSelect<DashboardFont> label="字体" value={prefs.font} onChange={font => onChange({ font })}
            options={fonts.map(item => ({ ...item, label: <span data-font={item.value}>{item.text}</span> }))} />
        </div>
      </div>
    </Section>}
    <Section title="数据源" icon={<Database size={15} />} className="settings-panel source-panel">
      {ready && <div className="settings-row source-visibility">
        <div className="setting-label"><Eye size={15} />显示平台</div>
        <div className="provider-options" role="group" aria-label="显示平台">
          {platforms.map(platform => {
            const on = prefs.visible_platforms === 'all' || prefs.visible_platforms === platform
            return <button type="button" aria-pressed={on} key={platform}
              disabled={on && prefs.visible_platforms !== 'all'} title={on && prefs.visible_platforms !== 'all' ? '至少显示一个平台' : undefined}
              onClick={() => choosePlatform(platform)}><Brand platform={platform} />{providerShort[platform]}{on && <Check size={13} />}</button>
          })}
        </div>
      </div>}
      <ResourceFeedback {...sources} hasData={!!sources.data} />
      <div className="source-list">
        {platforms.map(platform => {
          const snapshot = sources.data?.find(item => item.status.platform === platform)
          return snapshot ? <SourceCard key={platform} snapshot={snapshot} reload={sources.reload} /> : null
        })}
      </div>
    </Section>
    {ready && <Section className="settings-panel menubar-settings">
      <div className="settings-row">
        <div className="setting-label">状态栏</div>
        <div className="segmented menubar-options" role="group" aria-label="macOS 状态栏">
          <button type="button" aria-pressed={prefs.menu_bar === 'both'} onClick={() => onChange({ menu_bar: 'both' })}>同时显示</button>
          <button type="button" aria-pressed={prefs.menu_bar === 'fastest'} onClick={() => onChange({ menu_bar: 'fastest' })}>TPS 更高者</button>
        </div>
      </div>
    </Section>}
  </div>
}

function SourceCard({ snapshot, reload }: { snapshot: SourceSnapshot; reload: () => void }) {
  const { status } = snapshot
  const [working, setWorking] = useState(false)
  const [error, setError] = useState('')
  const [showDetails, setShowDetails] = useState(false)
  const connected = status.discovery === 'found'
  const last = status.last_sync
  const syncing = working || snapshot.syncing && !!snapshot.progress?.initial_import
  const state = syncing ? '同步中'
    : !connected ? status.discovery === 'unavailable' ? '无法读取' : '未发现'
    : last?.state === 'partial' ? '部分覆盖' : last?.state === 'failed' ? '同步失败'
    : last?.state === 'succeeded' ? '已同步' : '等待同步'
  const tone = !syncing && last?.state === 'succeeded' && connected ? 'success' : 'warning'

  const sync = async () => {
    setWorking(true)
    setError('')
    try {
      await api.sync(status.platform)
    } catch (error) {
      setError(errorMessage(error))
    } finally {
      setWorking(false)
      reload()
    }
  }

  return <article className="source-card">
    <div className="source-card-body">
      <div className="source-heading"><Brand platform={status.platform} /><strong>{provider[status.platform]}</strong>
        <span className={`tag tag-${tone}`}>{state}</span></div>
      {status.coverage && <div className="muted">
        {calendarLabel(status.coverage.first_observed_ms)} – {calendarLabel(status.coverage.last_observed_ms)}
      </div>}
      {syncing && snapshot.progress && <div className="muted" role="status">
        已处理 {fullNumber(snapshot.progress.processed)} 项{snapshot.progress.failed ? ` · ${snapshot.progress.failed} 项失败` : ''}
      </div>}
      {status.last_success_ms != null && !syncing && <div className="muted">最近同步 {timeLabel(status.last_success_ms)}</div>}
      {error && <div className="danger" role="alert">{error}</div>}
    </div>
    <div className="source-actions">
      <button className="quiet-button" type="button" onClick={() => setShowDetails(true)}>详情</button>
      <button type="button" className="secondary-button" aria-label={`重新扫描 ${provider[status.platform]}`}
        disabled={syncing} onClick={() => void sync()}>
        <RefreshCw size={13} className={syncing ? 'spinning' : undefined} />{syncing ? '扫描中' : connected ? '重新扫描' : '重新检查'}
      </button>
    </div>
    {showDetails && <Details title={`${provider[status.platform]} 数据源`} onClose={() => setShowDetails(false)}>
      <dl className="value-list">
        <div><dt>状态</dt><dd>{state}</dd></div>
        <div><dt>已观察记录</dt><dd>{fullNumber(status.coverage?.observed_records)}</dd></div>
        <div><dt>最近成功同步</dt><dd>{status.last_success_ms == null ? '—' : `${calendarLabel(status.last_success_ms)} ${timeLabel(status.last_success_ms)}`}</dd></div>
      </dl>
      {status.locations.length === 0 && <Empty>暂无已识别本地路径</Empty>}
      {status.locations.map(location => <p className="detail-text" key={location.path}>{location.path}{location.error && <small>{location.error}</small>}</p>)}
      {last?.stats.errors.map((message, index) => <p className="detail-text danger" key={index}>{message}</p>)}
    </Details>}
  </article>
}
