import { Activity as Pulse, ChevronRight, Clock3, Gauge, MessageSquare, Signal } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { SpeedChart } from './charts'
import { Details, Empty, ModelName, ResourceFeedback, Section } from './components'
import { api, errorMessage, LIVE_TPS_INTERVAL_MS, useResource } from './data'
import { duration, failureNames, fullNumber, modelKey, modelName, percentage, query, requestKey, requestStatus, timeLabel, tps } from './domain'
import type { HealthHour, LiveSession, PlatformFilter, RequestItem, Requests } from './domain'

const phases: Record<LiveSession['phase'], string> = {
  generating: '生成中', tools: '工具执行', idle: '空闲', unknown: '状态未知',
}

function HourStatus({ hour }: { hour: HealthHour }) {
  const total = hour.successes + hour.failures + hour.canceled + hour.unknown
  const tone = hour.failures > 0 ? 'failed' : hour.successes > 0 ? 'good' : total ? 'partial' : 'none'
  const label = `${timeLabel(hour.start_ms)}–${timeLabel(hour.end_ms)} · ${total
    ? `成功 ${hour.successes}，失败 ${hour.failures}，取消 ${hour.canceled}，未知 ${hour.unknown}` : '无样本'}`
  const kinds = Object.entries(hour.failure_kinds).map(([key, count]) => `${failureNames[key] ?? key} ${count}`)
  return <span className={`hour-status ${tone}`} title={[label, ...kinds].join(' · ')} />
}

function LiveActivity({ platform, palette }: { platform: PlatformFilter; palette: string }) {
  const activity = useResource(`live:${platform}`, () => api.activity(query(platform)), { interval: LIVE_TPS_INTERVAL_MS })
  const sessions = activity.data?.sessions.filter(item => item.phase !== 'idle') ?? []
  return <div className="activity-top">
    <Section title="当前响应" icon={<MessageSquare size={15} />} className="current-response">
      <ResourceFeedback {...activity} hasData={!!activity.data} />
      {activity.data && (sessions.length ? <div className="live-list">
        {sessions.slice(0, 8).map(item => {
          const live = activity.data?.live.find(sample => sample.session === item.session && sample.platform === item.platform)
          return <div className="live-row" key={`${item.platform}:${item.session}`}>
            <div><ModelName item={item} /><span className={item.phase === 'generating' ? 'tag tag-success' : 'tag'}>{phases[item.phase]}</span></div>
            <strong title={live?.reference_samples ? `基于 ${live.reference_samples} 个已完成样本估算` : undefined}>
              {live?.estimated_output_tps != null ? `${tps(live.estimated_output_tps)} tok/s` : '—'}
            </strong>
          </div>
        })}
      </div> : <Empty>当前空闲</Empty>)}
    </Section>
    <Section title="短窗口速度" icon={<Gauge size={15} />} className="speed-panel" action={<span className="muted">30 s</span>}>
      <SpeedChart points={activity.data?.series ?? []} palette={palette} />
    </Section>
  </div>
}

export function ActivityPage({ platform, palette }: { platform: PlatformFilter; palette: string }) {
  const health = useResource(`health:${platform}`, () => api.health(query(platform)), { interval: 18_000 })
  return <>
    <LiveActivity platform={platform} palette={palette} />
    <Section title="模型健康" icon={<Signal size={15} />} className="health-panel">
      <ResourceFeedback {...health} hasData={!!health.data} />
      {health.data && (health.data.models.length ? <div className="table-scroll"><table className="table health-table">
        <thead><tr><th>模型</th><th>状态 · 24 h</th><th className="numeric">样本</th><th className="numeric">成功率</th>
          <th className="numeric">延迟</th><th className="numeric">平均 tok/s</th></tr></thead>
        <tbody>{health.data.models.map(model => <tr key={modelKey(model)}>
          <td><ModelName item={model} /></td>
          <td><div className="hour-status-list" role="img" aria-label={`24 小时健康状态，成功率 ${percentage(model.success_rate)}`}>
            {model.hourly.map(hour => <HourStatus key={hour.start_ms} hour={hour} />)}
          </div></td>
          <td className="numeric">{model.calls}</td><td className="numeric">{percentage(model.success_rate)}</td>
          <td className="numeric">{duration(model.avg_latency_ms)}</td><td className="numeric">{tps(model.avg_output_tps)}</td>
        </tr>)}</tbody>
      </table></div> : <Empty>暂无模型健康样本</Empty>)}
    </Section>
    <RecentRequests key={platform} platform={platform} />
  </>
}

function RecentRequests({ platform }: { platform: PlatformFilter }) {
  const latest = useResource(`requests:${platform}`, () => api.requests(query(platform)), { interval: 3500 })
  const [archive, setArchive] = useState<{ rows: RequestItem[]; cursor: Requests['next_cursor']; end: number }>()
  const [pending, setPending] = useState(false)
  const [loadError, setLoadError] = useState('')
  const [detail, setDetail] = useState<RequestItem>()
  const knownKeys = useRef<Set<string> | null>(null)
  const liveRows = latest.data?.items ?? []
  const liveKeys = new Set(liveRows.map(requestKey))
  const freshKeys = knownKeys.current
  const rows = [...liveRows, ...(archive?.rows.filter(item => !liveKeys.has(requestKey(item))) ?? [])]
  const next = archive ? archive.cursor : latest.data?.next_cursor
  useEffect(() => {
    if (latest.data) {
      if (!knownKeys.current) knownKeys.current = new Set()
      for (const item of latest.data.items) knownKeys.current.add(requestKey(item))
    }
  }, [latest.data])

  const more = async () => {
    const end = archive?.end ?? latest.data?.end_ms
    if (!next || end == null || pending) return
    setPending(true)
    setLoadError('')
    try {
      const response = await api.requests(query(platform, end), next)
      // Keep the same paging anchor and preserve rows that have since scrolled out of the live batch.
      const collected = new Map((archive?.rows ?? liveRows).map(item => [requestKey(item), item]))
      for (const item of response.items) collected.set(requestKey(item), item)
      setArchive({ end, cursor: response.next_cursor, rows: [...collected.values()] })
    } catch (error) {
      setLoadError(errorMessage(error))
    } finally {
      setPending(false)
    }
  }

  return <Section className="request-panel" title="最近请求" icon={<Clock3 size={15} />}>
    <ResourceFeedback {...latest} hasData={!!latest.data} />
    {latest.data && (rows.length ? <>
      <div className="table-scroll"><table className="table request-table">
        <thead><tr><th>模型</th><th>状态</th><th className="numeric">输出 Token</th><th className="numeric">耗时</th>
          <th className="numeric">tok/s</th><th className="numeric">时间</th><th aria-label="详情" /></tr></thead>
        <tbody>{rows.map(item => <RecentRow key={requestKey(item)} item={item} onOpen={() => setDetail(item)}
          enter={freshKeys != null && liveKeys.has(requestKey(item)) && !freshKeys.has(requestKey(item))} />)}</tbody>
      </table></div>
      {next && <button className="quiet-button load-more" type="button" disabled={pending} onClick={() => void more()}>
        {pending ? '正在加载…' : '加载更多'}
      </button>}
      {loadError && <div className="coverage-caption" role="alert">{loadError}</div>}
    </> : <Empty>最近 24 小时暂无请求</Empty>)}
    {detail && <ResponseDetails item={detail} close={() => setDetail(undefined)} />}
  </Section>
}

function RecentRow({ item, onOpen, enter }: { item: RequestItem; onOpen: () => void; enter: boolean }) {
  const status = requestStatus(item)
  return <tr className={enter ? 'row-enter' : undefined}>
    <td><ModelName item={item} /></td><td><span className={status.tone}>{status.text}</span></td>
    <td className="numeric">{fullNumber(item.output_tokens)}</td><td className="numeric">{duration(item.duration_ms)}</td>
    <td className="numeric">{tps(item.output_tps)}</td><td className="numeric muted">{timeLabel(item.ended_ms)}</td>
    <td className="row-action"><button type="button" className="quiet-button icon-button"
      aria-label={`查看 ${modelName(item)} ${timeLabel(item.ended_ms)} 请求详情`} onClick={onOpen}><ChevronRight size={15} /></button></td>
  </tr>
}

const timingLabels: Record<string, string> = {
  request: '请求端到端', turn: '回合计时', stream: '流式计时', generation_step: '生成步骤',
}

function ResponseDetails({ item, close }: { item: RequestItem; close: () => void }) {
  const response = useResource(`detail:${requestKey(item)}`, () => api.requestDetail(item.platform, item.request_key))
  const data = response.data
  return <Details title="请求详情" onClose={close}>
    <div className="response-detail-heading"><Pulse size={16} /><ModelName item={item} /></div>
    <ResourceFeedback {...response} hasData={!!data} />
    <dl className="value-list"><div><dt>结果</dt><dd>{requestStatus(item).text}</dd></div>
      <div><dt>结束时间</dt><dd>{timeLabel(item.ended_ms)}</dd></div>
      <div><dt>输出 Token</dt><dd>{fullNumber(item.output_tokens)}</dd></div>
      <div><dt>耗时</dt><dd>{duration(item.duration_ms)}</dd></div>
      <div><dt>端到端 tok/s</dt><dd>{tps(item.output_tps)}</dd></div>
      {data && <>
        <div><dt>计时依据</dt><dd>{data.timing_basis ? (timingLabels[data.timing_basis] ?? data.timing_basis) : '—'}</dd></div>
        <div><dt>输入 Token</dt><dd>{fullNumber(data.input_tokens)}</dd></div>
        <div><dt>推理 Token</dt><dd>{fullNumber(data.reasoning_output_tokens)}</dd></div>
        <div><dt>缓存读取</dt><dd>{fullNumber(data.cached_input_tokens)}</dd></div>
        <div><dt>首 Token 等待</dt><dd>{duration(data.first_token_ms)}</dd></div>
        <div><dt>流式耗时</dt><dd>{duration(data.stream_ms)}</dd></div>
        <div><dt>流式 tok/s</dt><dd>{tps(data.stream_output_tps)}</dd></div>
      </>}
    </dl>
  </Details>
}
