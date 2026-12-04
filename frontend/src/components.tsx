import NumberFlow from '@number-flow/react'
import { AlertCircle, Check, ChevronDown, Grid2X2, Search, X } from 'lucide-react'
import { memo, useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import type { CSSProperties, KeyboardEvent, ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { compactFormat, countFormat, modelName, provider, providerShort } from './domain'
import type { DashboardNumberFormat, ModelIdentity, Platform, PlatformFilter } from './domain'
import codexLogo from './assets/codex.png'
import agyLogo from './assets/agy.png'
import tflowLogo from './assets/tflow.svg'

const brandImages = { codex: codexLogo, antigravity: agyLogo }
const fullMetricValue = new Intl.NumberFormat('en-US', { maximumFractionDigits: 8 })

export function Brand({ platform }: { platform: Platform }) {
  return <img className="brand" alt="" src={brandImages[platform]} draggable={false} />
}

export function ModelName({ item }: { item: ModelIdentity }) {
  return <span className="model-name" title={`${provider[item.platform]} · ${modelName(item)}`}>
    <Brand platform={item.platform} /><span>{modelName(item)}</span>
  </span>
}

export interface SelectOption<T extends string> {
  value: T
  label: ReactNode
  text: string
  shortLabel?: ReactNode
}

export function GlideSelect<T extends string>({ value, options, onChange, label, searchable = false }: {
  value: T
  options: SelectOption<T>[]
  onChange: (value: T) => void
  label: string
  searchable?: boolean
}) {
  const listId = useId()
  const trigger = useRef<HTMLButtonElement>(null)
  const panel = useRef<HTMLDivElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const searchInput = useRef<HTMLInputElement>(null)
  const [open, setOpen] = useState(false)
  const [present, setPresent] = useState(false)
  const [search, setSearch] = useState('')
  const [active, setActive] = useState(0)
  const [position, setPosition] = useState<{ top: number; left: number; width: number; maxHeight: number; bottom: boolean }>()
  const positioned = position != null
  const selected = options.find(option => option.value === value)
  const needle = search.trim().toLocaleLowerCase()
  const visible = needle ? options.filter(option => option.text.toLocaleLowerCase().includes(needle)) : options
  const activeIndex = Math.min(active, Math.max(0, visible.length - 1))

  const close = (restore: boolean) => {
    setOpen(false)
    if (restore) trigger.current?.focus()
  }

  const show = () => {
    setSearch('')
    setActive(Math.max(0, options.findIndex(option => option.value === value)))
    setPresent(true)
    setOpen(true)
  }

  const pick = (option: SelectOption<T>) => {
    onChange(option.value)
    close(true)
  }

  useLayoutEffect(() => {
    if (!open || !trigger.current) return
    const update = () => {
      const rect = trigger.current!.getBoundingClientRect()
      const width = Math.min(window.innerWidth - 20, Math.max(rect.width, searchable ? 252 : 145))
      const menuHeight = Math.min(282, options.length * 35 + (searchable ? 48 : 10))
      const below = window.innerHeight - rect.bottom - 16
      const above = rect.top - 16
      const bottom = below < menuHeight && above > below
      setPosition({
        top: bottom ? rect.top - 5 : rect.bottom + 5,
        left: Math.max(10, Math.min(rect.right - width, window.innerWidth - width - 10)),
        width, maxHeight: Math.min(282, Math.max(82, bottom ? above : below)), bottom,
      })
    }
    update()
    window.addEventListener('resize', update)
    window.addEventListener('scroll', update, true)
    return () => {
      window.removeEventListener('resize', update)
      window.removeEventListener('scroll', update, true)
    }
  }, [open, options.length, searchable])

  useLayoutEffect(() => {
    if (open && positioned) (searchable ? searchInput.current : list.current)?.focus({ preventScroll: true })
  }, [open, positioned, searchable])

  const reveal = (index: number) => list.current?.querySelector(`[data-index="${index}"]`)?.scrollIntoView({ block: 'nearest' })

  useEffect(() => {
    if (!present || open) return
    const timer = window.setTimeout(() => { setPresent(false); setPosition(undefined) }, 145)
    return () => clearTimeout(timer)
  }, [open, present])

  useEffect(() => {
    if (!open) return
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node
      if (!panel.current?.contains(target) && !trigger.current?.contains(target)) setOpen(false)
    }
    document.addEventListener('pointerdown', onPointer)
    return () => document.removeEventListener('pointerdown', onPointer)
  }, [open])

  const keydown = (event: KeyboardEvent) => {
    if (event.key === 'Escape') {
      event.preventDefault()
      close(true)
      return
    }
    if (event.key === 'Tab') { close(true); return }
    if (['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key) &&
        !(searchable && ['Home', 'End'].includes(event.key) && event.target === searchInput.current)) {
      event.preventDefault()
      const last = Math.max(0, visible.length - 1)
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? last
        : Math.max(0, Math.min(last, activeIndex + (event.key === 'ArrowDown' ? 1 : -1)))
      setActive(next)
      reveal(next)
    }
    if (event.key === 'Enter' || (!searchable && event.key === ' ')) {
      event.preventDefault()
      const option = visible[activeIndex]
      if (option) pick(option)
    }
  }

  return <>
    <button ref={trigger} type="button" className="glide-trigger" aria-label={`${label}：${selected?.text ?? value}`}
      aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? listId : undefined}
      onClick={() => open ? close(true) : show()}
      onKeyDown={event => {
        if (['ArrowDown', 'ArrowUp'].includes(event.key) && !open) {
          event.preventDefault()
          show()
        }
      }}>
      <span className="glide-label">{selected?.shortLabel ?? selected?.label ?? value}</span>
      <ChevronDown size={13} />
    </button>
    {present && createPortal(
      <div ref={panel} className={`glide-popover${open ? ' is-open' : ' is-closing'}${position?.bottom ? ' is-above' : ''}`}
        aria-hidden={!open} inert={!open}
        style={position ? { top: position.top, left: position.left, width: position.width, maxHeight: position.maxHeight } : { visibility: 'hidden' }}
        onKeyDown={keydown}>
        {searchable && <label className="glide-search"><Search size={14} />
          <input ref={searchInput} role="combobox" aria-label="搜索模型" aria-expanded={open} aria-controls={listId}
            aria-autocomplete="list" aria-activedescendant={visible.length ? `${listId}-${activeIndex}` : undefined}
            placeholder="搜索模型" value={search} onChange={event => { setSearch(event.target.value); setActive(0) }} />
          {search && <button type="button" aria-label="清除搜索" tabIndex={-1} onClick={() => { setSearch(''); setActive(0); searchInput.current?.focus() }}><X size={13} /></button>}
        </label>}
        <div className="glide-list" ref={list} id={listId} role="listbox" aria-label={label} tabIndex={-1}
          aria-activedescendant={!searchable && visible.length ? `${listId}-${activeIndex}` : undefined}>
          <div className="glide-options">
            {visible.length > 0 && <div className="glide-highlight" style={{ '--option-index': activeIndex } as CSSProperties} />}
            {visible.map((option, index) =>
              <div key={option.value} id={`${listId}-${index}`} data-index={index}
                role="option" aria-selected={option.value === value} className="glide-option"
                onPointerMove={() => setActive(index)} onMouseDown={event => event.preventDefault()}
                onClick={() => pick(option)}>
                <span>{option.label}</span>{option.value === value && <Check size={15} />}
              </div>,
            )}
            {!visible.length && <div className="glide-empty">没有匹配的模型</div>}
          </div>
        </div>
      </div>, document.body,
    )}
  </>
}

export function PlatformMenu({ selection, onChange }: { selection: PlatformFilter; onChange: (value: PlatformFilter) => void }) {
  return <GlideSelect<PlatformFilter> label="平台" value={selection} onChange={onChange}
    options={[
      { value: 'all', text: 'ALL', label: <><Grid2X2 size={15} className="all-icon" /> ALL</> },
      { value: 'antigravity', text: 'Agy', label: <><Brand platform="antigravity" /> {providerShort.antigravity}</> },
      { value: 'codex', text: 'GPT', label: <><Brand platform="codex" /> {providerShort.codex}</> },
    ]} />
}

export function Section({ title, icon, action, className, children }: {
  title?: ReactNode; icon?: ReactNode; action?: ReactNode; className?: string; children: ReactNode
}) {
  return <section className={`panel${className ? ` ${className}` : ''}`}>
    {(title || action) && <header className="panel-header">
      {title && <h2>{icon}{title}</h2>}{action}
    </header>}
    {children}
  </section>
}

export function ResourceFeedback({ error, pending, hasData, reload }: {
  error?: string; pending: boolean; hasData: boolean; reload?: () => void
}) {
  if (error) return <div className={`load-message${hasData ? ' compact-message' : ''}`} role="status">
    <AlertCircle size={15} /><span>{hasData ? '刷新失败，保留上次数据。' : '读取失败。'} <span className="muted" title={error}>{error}</span></span>
    {reload && <button className="quiet-button" type="button" onClick={reload}>重试</button>}
  </div>
  if (pending && !hasData) return <div className="skeleton-content" role="status" aria-label="加载中">
    <span /><span /><span />
  </div>
  return null
}

export function Empty({ children = '暂无数据' }: { children?: ReactNode }) {
  return <p className="empty-state">{children}</p>
}

export const Metric = memo(function Metric({ label, icon, value, format = compactFormat, prefix, suffix, footer, animated = false, display }: {
  label: ReactNode
  icon?: ReactNode
  value?: number | null
  format?: DashboardNumberFormat
  prefix?: string
  suffix?: string
  footer?: ReactNode
  animated?: boolean
  display?: ReactNode
}) {
  const motion = useReducedMotion()
  return <article className="panel metric">
    <div className="metric-label">{icon}{label}</div>
    <div className="metric-number" title={value != null ? `${prefix ?? ''}${fullMetricValue.format(value)}${suffix ?? ''}` : undefined}>
      {display ?? (value == null ? '—' : animated
        ? <NumberFlow value={value} locales="en-US" format={format} prefix={prefix} suffix={suffix}
          animated={!motion} spinTiming={{ duration: 265, easing: 'ease-out' }} />
        : `${prefix ?? ''}${new Intl.NumberFormat('en-US', format ?? countFormat).format(value)}${suffix ?? ''}`)}
    </div>
    {footer && <div className="metric-footer">{footer}</div>}
  </article>
})

export function useReducedMotion() {
  const [reduced, setReduced] = useState(() => matchMedia('(prefers-reduced-motion: reduce)').matches)
  useEffect(() => {
    const preference = matchMedia('(prefers-reduced-motion: reduce)')
    const change = () => setReduced(preference.matches)
    preference.addEventListener('change', change)
    return () => preference.removeEventListener('change', change)
  }, [])
  return reduced
}

export function AppMark() {
  return <img className="app-mark" src={tflowLogo} alt="" draggable={false} />
}

export function Details({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null)
  const id = useId()
  useEffect(() => {
    const dialog = ref.current
    if (dialog && !dialog.open) dialog.showModal()
    return () => { if (dialog?.open) dialog.close() }
  }, [])
  return <dialog ref={ref} className="details" aria-labelledby={id} onCancel={event => { event.preventDefault(); onClose() }}
    onClick={event => { if (event.target === ref.current) onClose() }}>
    <article>
      <header><h2 id={id}>{title}</h2><button className="quiet-button icon-button" type="button" aria-label="关闭" onClick={onClose}><X size={18} /></button></header>
      <div className="details-content">{children}</div>
    </article>
  </dialog>
}
