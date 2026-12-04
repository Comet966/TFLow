import { memo, useMemo, useRef, useState } from 'react'
import type { CSSProperties, KeyboardEvent } from 'react'
import { compact, fullNumber, percentage, timeLabel, timezone, tps } from './domain'
import type { HeatDay, Hourly, SpeedPoint } from './domain'
import { modelKey, modelName } from './domain'
import { Empty } from './components'

export const palettes = [
  { id: 'default', label: '蓝紫', colors: ['#345ee8', '#7754cf', '#098576'], tint: '#dce7ff' },
  { id: 'jade', label: '青绿', colors: ['#155ec4', '#0b8871', '#7856c6'], tint: '#d5eee6' },
  { id: 'ocean', label: '海蓝', colors: ['#2564ac', '#628fe2', '#0d8678'], tint: '#d8e9ff' },
  { id: 'slate', label: '灰蓝', colors: ['#4b647e', '#717caf', '#4784ad'], tint: '#dce5f3' },
  { id: 'fog', label: '青灰', colors: ['#526e73', '#779ca5', '#168977'], tint: '#dcebec' },
  { id: 'mint', label: '薄荷', colors: ['#108f80', '#27ad9b', '#4064c5'], tint: '#c9eee7' },
  { id: 'grass', label: '草绿', colors: ['#2c8556', '#65a457', '#0e8170'], tint: '#daf0d3' },
  { id: 'olive', label: '橄榄', colors: ['#60764e', '#8a9b62', '#35886a'], tint: '#e4ebdb' },
  { id: 'gold', label: '金黄', colors: ['#956c03', '#cfa429', '#0a8974'], tint: '#fdf0c0' },
  { id: 'orange', label: '橙色', colors: ['#ad612e', '#d9804b', '#168678'], tint: '#ffe2cc' },
  { id: 'clay', label: '暖棕', colors: ['#825846', '#b77c63', '#058876'], tint: '#f0dfd5' },
  { id: 'rose', label: '玫瑰', colors: ['#a74e64', '#cc6981', '#0b8576'], tint: '#f9dbe3' },
  { id: 'pink', label: '粉色', colors: ['#a24f94', '#ce77b9', '#078871'], tint: '#f5deef' },
  { id: 'lavender', label: '薰衣草', colors: ['#7853b7', '#a075cf', '#0b8576'], tint: '#eae1fc' },
] as const

export const paletteById = (id: string) => palettes.find(item => item.id === id) ?? palettes[0]

const extraColors = ['#d89a3e', '#cc6880', '#4d83af', '#8a9a45', '#8e6d9a']

type Series = { key: string; label: string; color: string; points: (number | null)[] }
export type MetricMode = 'tokens' | 'calls'

function linePath(series: (number | null)[], xAt: (index: number) => number, yAt: (value: number) => number) {
  let path = ''
  let previous: { x: number; y: number } | null = null
  series.forEach((point, index) => {
    if (point == null) { previous = null; return }
    const x = xAt(index)
    const y = yAt(point)
    if (previous) {
      const middle = (x + previous.x) / 2
      path += ` C${middle},${previous.y} ${middle},${y} ${x},${y}`
    } else {
      path += ` M${x},${y} L${x + 0.01},${y}`
    }
    previous = { x, y }
  })
  return path
}

function niceMaximum(maximum: number) {
  if (maximum <= 4) return 4
  const unit = 10 ** Math.floor(Math.log10(maximum / 4))
  return Math.ceil(maximum / (4 * unit)) * 4 * unit
}

function LineChart({ series, labels, highlight, small = false, caption }: {
  series: Series[]; labels: string[]; highlight?: string | null; small?: boolean; caption: string
}) {
  const [cursor, setCursor] = useState<number | null>(null)
  const width = small ? 620 : 760
  const height = small ? 94 : 214
  const left = small ? 10 : 48
  const right = width - 14
  const top = 10
  const bottom = height - (small ? 10 : 26)
  const count = Math.max(2, labels.length)
  const maximum = niceMaximum(Math.max(0, ...series.flatMap(item => item.points.map(value => value ?? 0))))
  const x = (index: number) => left + (right - left) * index / (count - 1)
  const y = (value: number) => bottom - (bottom - top) * value / maximum
  const step = Math.max(1, Math.ceil((labels.length - 1) / 6))
  const displayed = cursor == null ? null : Math.min(labels.length - 1, cursor)
  const values = displayed == null ? [] : series.flatMap(item => {
    const value = item.points[displayed]
    return value == null ? [] : [{ ...item, value }]
  })
  const hasPoints = series.some(item => item.points.some(value => value != null))
  if (!hasPoints) return <div className={`chart-empty${small ? ' small-chart' : ''}`}><Empty>暂无可绘制数据</Empty></div>

  return <div className={`line-chart${small ? ' small-chart' : ''}`} role="group" aria-label={caption} tabIndex={0}
    onPointerLeave={() => setCursor(null)} onBlur={() => setCursor(null)}
    onPointerMove={event => {
      const rectangle = event.currentTarget.getBoundingClientRect()
      const plotX = (event.clientX - rectangle.left) * width / rectangle.width
      setCursor(Math.min(labels.length - 1, Math.max(0, Math.round((plotX - left) / (right - left) * (count - 1)))))
    }}
    onKeyDown={event => {
      if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
        event.preventDefault()
        const index = cursor ?? 0
        setCursor(Math.min(labels.length - 1, Math.max(0, index + (event.key === 'ArrowLeft' ? -1 : 1))))
      }
    }}>
    <svg viewBox={`0 0 ${width} ${height}`} preserveAspectRatio="none" aria-hidden="true">
      {!small && [0, 1, 2, 3, 4].map(index => {
        const value = maximum * index / 4
        return <g key={index}><line className="chart-grid" x1={left} x2={right} y1={y(value)} y2={y(value)} />
          <text x={left - 8} y={y(value) + 4} textAnchor="end">{compact(value)}</text></g>
      })}
      {!small && labels.map((label, index) => (index % step === 0 || index === labels.length - 1 && index % step >= step / 2) &&
        <text key={index} x={x(index)} y={height - 8} textAnchor="middle">{label}</text>)}
      {series.map(item => <path key={item.key} d={linePath(item.points, x, y)}
        fill="none" stroke={item.color} strokeWidth={small ? 2 : 2.2} strokeLinecap="round"
        strokeLinejoin="round" opacity={!highlight || highlight === item.key ? 1 : 0.2}
        strokeDasharray={item.key === 'estimated' ? '5 4' : undefined} vectorEffect="non-scaling-stroke" />)}
      {displayed != null && displayed >= 0 && <>
        <line className="chart-crosshair" x1={x(displayed)} x2={x(displayed)} y1={top} y2={bottom} />
        {values.map(item => <circle key={item.key} r={3.8} cx={x(displayed)} cy={y(item.value)} fill={item.color} />)}
      </>}
    </svg>
    {displayed != null && displayed >= 0 && <div className="chart-tooltip"
      style={{ left: `${Math.min(73, Math.max(3, x(displayed) / width * 100))}%` }}>
      <strong>{labels[displayed]}</strong>
      {values.length ? values.map(item => <span key={item.key}><i style={{ background: item.color }} />{item.label} <b>{small ? tps(item.value) : fullNumber(item.value)}</b></span>) : <span>暂无观测</span>}
    </div>}
  </div>
}

export const TrendAndShare = memo(function TrendAndShare({ report, mode, onMode, palette }: {
  report: Hourly | undefined; mode: MetricMode; onMode: (mode: MetricMode) => void; palette: string
}) {
  const [highlight, setHighlight] = useState<string | null>(null)
  const colors = [...paletteById(palette).colors, ...extraColors]
  const field = mode === 'tokens' ? 'total_tokens' : 'calls'
  const models = [...(report?.models ?? [])].sort((a, b) =>
    b.totals.total_tokens - a.totals.total_tokens || modelKey(a).localeCompare(modelKey(b)),
  )
  const series = models.map((model, index) => ({
    key: modelKey(model), label: modelName(model), color: colors[index % colors.length]!,
    points: model.hourly.map((bucket, bucketIndex) => {
      const coverage = report?.buckets[bucketIndex]?.coverage.find(item => item.platform === model.platform)?.state
      return coverage === 'unobserved' && bucket[field] === 0 || mode === 'tokens' && bucket.total_tokens === 0 && bucket.missing_token_records > 0
        ? null : bucket[field]
    }),
    value: model.totals[field],
  })).filter(item => item.points.some(value => value != null && value > 0))
    .sort((a, b) => b.value - a.value)
  const total = report?.totals[field] ?? 0
  const coverage = report?.buckets.flatMap(bucket => bucket.coverage) ?? []
  const partiallyCovered = coverage.some(bucket => bucket.state !== 'observed')
  const missingRecords = (report?.totals.missing_token_records ?? 0) > 0
  const partialCalls = (report?.totals.usage_only_records ?? 0) > 0

  return <div className="trend-grid">
    <section className="panel trend-panel">
      <header className="panel-header">
        <h2>Trending</h2>
        <div className="segmented" role="group" aria-label="图表指标">
          <button type="button" aria-pressed={mode === 'tokens'} onClick={() => onMode('tokens')}>Token</button>
          <button type="button" aria-pressed={mode === 'calls'} onClick={() => onMode('calls')}>Calls</button>
        </div>
      </header>
      <LineChart series={series} labels={report?.buckets.map(bucket => timeLabel(bucket.start_ms)) ?? []}
        highlight={highlight} caption="近 24 小时模型趋势" />
      {!!series.length && <div className="trend-legend">
        {series.map(item => <button type="button" key={item.key}
          onPointerEnter={() => setHighlight(item.key)} onPointerLeave={() => setHighlight(null)}
          onFocus={() => setHighlight(item.key)} onBlur={() => setHighlight(null)}>
          <i style={{ background: item.color }} />{item.label}
        </button>)}
      </div>}
      {report && (partiallyCovered || (mode === 'tokens' ? missingRecords : partialCalls)) &&
        <div className="coverage-caption" title="部分小时或记录缺少可确认的数据，图表显示本机已有统计。">部分记录未覆盖</div>}
    </section>
    <section className="panel share-panel">
      <header className="panel-header"><h2>Rating</h2></header>
      <Donut values={series} total={total} highlight={highlight} mode={mode} />
      <div className="donut-legend">
        {series.map(item => <button type="button" key={item.key}
          onPointerEnter={() => setHighlight(item.key)} onPointerLeave={() => setHighlight(null)}
          onFocus={() => setHighlight(item.key)} onBlur={() => setHighlight(null)}>
          <span><i style={{ background: item.color }} />{item.label}</span>
          <span>{compact(item.value)}</span><strong>{total ? percentage(item.value / total) : '—'}</strong>
        </button>)}
      </div>
    </section>
  </div>
})

function Donut({ values, total, highlight, mode }: {
  values: { key: string; color: string; value: number }[]
  total: number; highlight: string | null; mode: MetricMode
}) {
  const radius = 47
  const circumference = Math.PI * 2 * radius
  let offset = 0
  return <div className="donut" role="img" aria-label={`模型占比，合计 ${total ? fullNumber(total) : '暂无用量'}`}>
    <svg viewBox="0 0 114 114" aria-hidden="true">
      <circle cx="57" cy="57" r={radius} fill="none" stroke="var(--track)" strokeWidth="11" />
      {total > 0 && values.map(item => {
        const length = circumference * (item.value / total)
        const start = offset
        offset += length
        return <circle key={item.key} cx="57" cy="57" r={radius} fill="none" stroke={item.color}
          opacity={!highlight || highlight === item.key ? 1 : 0.23} strokeWidth="11"
          strokeDasharray={`${length} ${circumference}`} strokeDashoffset={-start} transform="rotate(-90 57 57)" />
      })}
    </svg>
    <div><strong>{total ? compact(total) : '—'}</strong><span>{mode === 'tokens' ? 'Token' : 'Calls'}</span></div>
  </div>
}

const speedTime = new Intl.DateTimeFormat('en-GB', {
  hour: '2-digit', minute: '2-digit', second: '2-digit', fractionalSecondDigits: 1, timeZone: timezone,
})

export function SpeedChart({ points, palette }: { points: SpeedPoint[]; palette: string }) {
  const colors = paletteById(palette).colors
  const series = [
    { key: 'completed', label: '已完成', color: colors[0], points: points.map(point => point.completed_tps) },
    { key: 'estimated', label: '估算', color: colors[1], points: points.map(point => point.estimated_tps) },
  ]
  return <LineChart series={series} labels={points.map(point => speedTime.format(point.start_ms))} small caption="最近 30 秒生成速度" />
}

const DAY_MS = 86_400_000
const englishMonth = new Intl.DateTimeFormat('en-US', { month: 'short', timeZone: 'UTC' })
const dayTimestamp = (date: string) => new Date(`${date}T00:00:00Z`).getTime()

export const AnnualHeatmap = memo(function AnnualHeatmap({ days, selected, onSelect, palette }: {
  days: HeatDay[]; selected: string; onSelect: (date: string) => void; palette: string
}) {
  const scroller = useRef<HTMLDivElement>(null)
  const [focused, setFocused] = useState<string>()
  const position = useMemo(() => {
    const first = days[0]
    if (!first) return { cells: [], columns: 53, months: [], placeholders: [] }
    const firstMs = dayTimestamp(first.date)
    const firstWeekday = new Date(firstMs).getUTCDay()
    const months: { label: string; column: number }[] = []
    const cells = days.map(day => {
      const timestamp = dayTimestamp(day.date)
      const index = (timestamp - firstMs) / DAY_MS + firstWeekday
      const column = Math.floor(index / 7) + 1
      if (day.date.endsWith('-01') || day.date === first.date && !days[3]?.date.endsWith('-01')) {
        if (months.at(-1)?.column !== column) months.push({ label: englishMonth.format(timestamp), column })
      }
      return { ...day, column, row: index % 7 + 1 }
    })
    const last = cells.at(-1)
    const columns = last?.column ?? 53
    const lastRow = last?.row ?? 7
    const placeholders = [
      ...Array.from({ length: firstWeekday }, (_, index) => ({ column: 1, row: index + 1 })),
      ...Array.from({ length: 7 - lastRow }, (_, index) => ({ column: columns, row: lastRow + index + 1 })),
    ]
    return { cells, columns, months, placeholders }
  }, [days])
  const levels = useMemo(() => {
    const positive = days.map(day => day.totals.total_tokens).filter(value => value > 0).sort((a, b) => a - b)
    return [0.25, 0.50, 0.75].map(percentile => positive[Math.floor(positive.length * percentile)] ?? 0)
  }, [days])
  const dateInView = position.cells.some(day => day.date === selected)
  const tabDate = focused && position.cells.some(day => day.date === focused) ? focused
    : dateInView ? selected : position.cells.at(-1)?.date
  const chooseAdjacent = (event: KeyboardEvent, index: number) => {
    const offsets: Record<string, number> = { ArrowUp: -1, ArrowDown: 1, ArrowLeft: -7, ArrowRight: 7 }
    const offset = offsets[event.key]
    if (offset == null) return
    event.preventDefault()
    const next = position.cells[Math.min(position.cells.length - 1, Math.max(0, index + offset))]
    if (!next) return
    setFocused(next.date)
    scroller.current?.querySelector<HTMLButtonElement>(`[data-date="${next.date}"]`)?.focus()
  }

  if (!days.length) return <Empty>暂无历史日格</Empty>
  return <div className="heat-scroll" ref={scroller} style={{
    '--weeks': position.columns, '--heat-accent': paletteById(palette).colors[0],
  } as CSSProperties}>
    <div className="heat-months" aria-hidden="true">
      {position.months.map(month => <span key={month.column} style={{ gridColumn: `${month.column} / span 3` }}>{month.label}</span>)}
    </div>
    <div className="heat-grid" role="group" aria-label="年度用量热力图。用方向键定位日期，回车选中。">
      {position.placeholders.map(({ column, row }) => <span key={`${column}-${row}`} aria-hidden="true"
        className="heat-cell" data-level="0" style={{ gridColumn: column, gridRow: row }} />)}
      {position.cells.map((day, index) => {
        const amount = day.totals.total_tokens
        const coverage = day.coverage === 'unobserved' ? '无记录' : day.coverage === 'partial' ? '部分覆盖' : ''
        const level = amount === 0 ? '0' : String(1 + levels.filter(cutoff => amount > cutoff).length)
        const label = [day.date, day.coverage !== 'unobserved' ? `${fullNumber(amount)} Token` : '', coverage].filter(Boolean).join('，')
        return <button key={day.date} type="button" data-date={day.date} data-level={level}
          aria-label={label} title={label} aria-pressed={day.date === selected} tabIndex={day.date === tabDate ? 0 : -1}
          className="heat-cell" style={{ gridColumn: day.column, gridRow: day.row }}
          onFocus={() => setFocused(day.date)} onClick={() => onSelect(day.date)}
          onKeyDown={event => chooseAdjacent(event, index)} />
      })}
    </div>
  </div>
})
