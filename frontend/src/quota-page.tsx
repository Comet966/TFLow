import { CircleHelp, RefreshCw, WalletCards } from 'lucide-react'
import { useState } from 'react'
import { Brand, Details, Empty, GlideSelect, ModelName, ResourceFeedback, Section } from './components'
import { api, errorMessage, useResource } from './data'
import { costGapNames, countUnpriced, fullNumber, modelKey, modelName, money, platformsFor, provider, providerShort, query, timeLabel } from './domain'
import type { CostEstimate, ModelCost, Platform, PlatformFilter, QuotaStatus, Rate } from './domain'
import { QuotaCard, quotaOrder } from './usage-pages'

const periods = ['Day', 'Week', 'Month', 'ALL'] as const
type Period = typeof periods[number]

function costStart(period: Period, end: number) {
  if (period === 'ALL') return 0
  const date = new Date(end)
  const days = period === 'Day' ? 1 : period === 'Week' ? 7 : 30
  date.setDate(date.getDate() - days + 1)
  date.setHours(0, 0, 0, 0)
  return Math.min(end - 1, date.getTime())
}

const quotaStateText: Record<QuotaStatus['state'], string> = {
  never_refreshed: '尚未刷新', refreshing: '正在刷新', fresh: '已更新', stale: '上次有效快照', unavailable: '暂不可用',
}

function QuotaGroup({ platform, value, now, reload }: {
  platform: Platform; value: QuotaStatus | undefined; now: number; reload: () => void
}) {
  const [refreshing, setRefreshing] = useState(false)
  const [error, setError] = useState('')
  const [showError, setShowError] = useState(false)
  const account = useResource(`account:${platform}`, () => api.account(platform), { enabled: platform === 'codex' })
  const refresh = async () => {
    setRefreshing(true)
    setError('')
    try {
      await api.refreshQuota(platform)
      reload()
    } catch (error) {
      setError(errorMessage(error))
    } finally {
      setRefreshing(false)
    }
  }
  const issue = error || value?.error
  const groups = new Map<string, NonNullable<QuotaStatus['buckets']>>()
  for (const bucket of quotaOrder(value?.buckets ?? [])) {
    groups.set(bucket.group_id, [...(groups.get(bucket.group_id) ?? []), bucket])
  }
  const loading = refreshing || value?.state === 'refreshing'

  return <Section className="platform-quota" title={<><Brand platform={platform} />{providerShort[platform]}</>}
    action={<button className="quiet-button icon-button" type="button" title="刷新额度"
      aria-label={`刷新 ${provider[platform]} 额度`} disabled={loading} onClick={() => void refresh()}>
      <RefreshCw size={15} className={loading ? 'spinning' : undefined} />
    </button>}>
    <div className="quota-meta">
      {account.data && <span className="muted">{account.data.email ?? account.data.kind}</span>}
      {value && <span className={value.state === 'stale' ? 'warning' : 'muted'}>
        {quotaStateText[value.state]}{value.last_success_ms != null ? ` · ${timeLabel(value.last_success_ms)}` : ''}
      </span>}
      {issue && <button type="button" className="quiet-button" onClick={() => setShowError(true)}>查看原因</button>}
    </div>
    {value && groups.size > 0 ? [...groups].map(([group, buckets]) => <div className="quota-group" key={group}>
      {groups.size > 1 && <h3>{buckets[0]?.group_name ?? group}</h3>}
      <div className="quota-buckets">{buckets.map(bucket =>
        <QuotaCard key={bucket.bucket_id} quota={value} bucket={bucket} now={now} />,
      )}</div>
    </div>) : <Empty>{loading ? '正在读取额度…' : '暂无可用额度'}</Empty>}
    {showError && <Details title={`${provider[platform]} 额度读取状态`} onClose={() => setShowError(false)}>
      <p className="detail-text">{issue}</p>
    </Details>}
  </Section>
}

function EstimateCoverage({ estimate }: { estimate: CostEstimate }) {
  const missing = countUnpriced(estimate)
  return <span className="muted">{fullNumber(estimate.priced.records)} 条可折算{missing > 0 ? ` · ${fullNumber(missing)} 条未折算` : ''}</span>
}

export function Quotas({ platform, now, resource }: {
  platform: PlatformFilter; now: number; resource: ReturnType<typeof useResource<QuotaStatus[]>>
}) {
  const [period, setPeriod] = useState<Period>('Day')
  const [rate, setRate] = useState<ModelCost>()
  const cost = useResource(`cost:${platform}:${period}`, () => {
    const filter = query(platform)
    return api.cost(filter, costStart(period, filter.end_ms))
  }, { interval: 35_000 })
  const chosen = platformsFor(platform)
  const models = [...(cost.data?.models ?? [])].sort((a, b) =>
    Number(b.api_equivalent_usd.amount ?? -1) - Number(a.api_equivalent_usd.amount ?? -1),
  )
  return <>
    <ResourceFeedback {...resource} hasData={!!resource.data} />
    <div className={`quota-grid${chosen.length === 1 ? ' one-column' : ''}`}>
      {chosen.map(item => <QuotaGroup key={item} platform={item} now={now} reload={resource.reload}
        value={resource.data?.find(quota => quota.platform === item)} />)}
    </div>
    <Section className="cost-panel" title="Cost" icon={<WalletCards size={15} />}
      action={<GlideSelect<Period> label="费用时间范围" value={period} onChange={setPeriod}
        options={periods.map(item => ({ value: item, text: item, label: item }))} />}>
      <ResourceFeedback {...cost} hasData={!!cost.data} />
      {cost.data && <>
        <div className={`cost-metrics${chosen.length === 1 ? ' one-column' : ''}`}>
          {chosen.map(item => {
            const report = cost.data?.platforms.find(row => row.platform === item)
            return <article className="cost-metric" key={item}>
              <div className="metric-label"><Brand platform={item} />{providerShort[item]} API 等价费用</div>
              <strong>{money(report?.api_equivalent_usd.amount)}</strong>
              {report && <div className="cost-info">
                <EstimateCoverage estimate={report.api_equivalent_usd} />
                {report.reference_credits.amount != null && <span>{report.reference_credits.amount} credits</span>}
              </div>}
            </article>
          })}
        </div>
        {models.length ? <div className="table-scroll"><table className="table cost-table">
          <thead><tr><th>模型</th><th className="numeric">API 等价费用</th><th className="numeric">费率</th></tr></thead>
          <tbody>{models.map(model => <tr key={modelKey(model)}>
            <td><ModelName item={model} /></td>
            <td className="numeric">{money(model.api_equivalent_usd.amount)}</td>
            <td className="numeric"><button className="quiet-button icon-button" type="button"
              aria-label={`查看 ${modelName(model)} 费率`} onClick={() => setRate(model)}><CircleHelp size={15} /></button></td>
          </tr>)}</tbody>
        </table></div> : <Empty>该时段暂无可折算记录</Empty>}
      </>}
    </Section>
    {rate && <Details title={`${modelName(rate)} · 费率`} onClose={() => setRate(undefined)}>
      <dl className="value-list">
        <div><dt>API 模型</dt><dd>{rate.api_model ?? '未匹配'}</dd></div>
        <div><dt>费率版本</dt><dd>{cost.data?.rate_catalog ?? '—'}</dd></div>
      </dl>
      {rate.api_rates.map(item => <RateDetails key={item.tier} rate={item} unit="USD" />)}
      {rate.credit_rate && <RateDetails rate={rate.credit_rate} unit="credits" />}
      {Object.entries(rate.api_equivalent_usd.unpriced).map(([key, count]) =>
        <div className="coverage-caption" key={key}>{costGapNames[key] ?? key} · {count.records} 条</div>,
      )}
    </Details>}
  </>
}

function RateDetails({ rate, unit }: { rate: Rate; unit: string }) {
  return <section className="detail-section">
    <h3>{rate.tier} · {unit} / 百万 Token</h3>
    <dl className="value-list">
      <div><dt>未缓存输入</dt><dd>{rate.uncached_input_per_million}</dd></div>
      <div><dt>缓存读取</dt><dd>{rate.cached_input_per_million}</dd></div>
      <div><dt>输出</dt><dd>{rate.output_per_million}</dd></div>
      <div><dt>来源</dt><dd className="detail-source">{rate.source}</dd></div>
    </dl>
  </section>
}
