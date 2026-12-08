import { getCurrentWebview } from '@tauri-apps/api/webview'
import DOMPurify from 'dompurify'
import { marked } from 'marked'
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import * as A from '../lib/actions'
import { copyText, errorText } from '../lib/bridge'
import * as C from '../lib/claude'
import { toast } from '../lib/dialogs'
import { useHints } from '../lib/hints'
import { charWidth } from '../lib/metrics'
import { register } from '../lib/panes'
import { basename, isAbsolute, isInside, join, normalize } from '../lib/paths'
import * as S from '../lib/store'

const PAGE = 150
const none: C.Item[] = []
const external = /^[a-z][a-z0-9+.-]*:/i

function relative(path: string, root: string): string {
  return isInside(path, root) && path !== root ? path.slice(root.length + 1) : path
}

function Markdown({ text, root }: { text: string; root: string }) {
  const html = useMemo(() => DOMPurify.sanitize(marked.parse(text, { gfm: true, async: false }), { FORBID_TAGS: ['form', 'img'] }), [text])
  const onClick = (e: React.MouseEvent) => {
    const href = (e.target as Element).closest('a')?.getAttribute('href')
    if (!href) return
    e.preventDefault()
    if (external.test(href)) {
      copyText(href)
      toast(`Copied the link: ${href}`)
    } else {
      const [file, line] = decodeURIComponent(href).split(/[#:](?=L?\d)/)
      A.openFile(normalize(isAbsolute(file) ? file : join(root, file)), Number(line?.replace('L', '')) || undefined)
    }
  }
  return <div className="markdown chat-md" onClick={onClick} dangerouslySetInnerHTML={{ __html: html }} />
}

/** What a tool call is about, in a few words: its command, file or pattern. */
function toolSummary(t: C.Tool, root: string): { what: string; file?: string } {
  const i = t.input ?? {}
  const file = i.file_path ?? i.notebook_path
  if (typeof file === 'string') return { what: relative(file, root), file }
  const first = [i.command, i.pattern, i.url, i.query, i.description, i.prompt, i.skill].find((v) => typeof v === 'string')
  return { what: first ? String(first).split('\n')[0] : '' }
}

function editLines(i: any): string | null {
  const edits: { old_string?: string; new_string?: string }[] = Array.isArray(i.edits) ? i.edits : i.old_string !== undefined ? [i] : []
  if (!edits.length) return null
  return edits
    .map((e) => [...(e.old_string ?? '').split('\n').map((l) => `- ${l}`), ...(e.new_string ?? '').split('\n').map((l) => `+ ${l}`)].join('\n'))
    .join('\n⋯\n')
}

function Diff({ text }: { text: string }) {
  return (
    <pre className="chat-pre">
      {text.split('\n').map((l, i) => (
        <div key={i} className={l.startsWith('+ ') ? 'git-add-line' : l.startsWith('- ') ? 'git-del-line' : ''}>
          {l || ' '}
        </div>
      ))}
    </pre>
  )
}

function ToolCard({ tool, root }: { tool: C.Tool; root: string }) {
  const [open, setOpen] = useState(false)
  const { what, file } = toolSummary(tool, root)
  const i = tool.input ?? {}
  const diff = open ? editLines(i) : null
  const state = tool.result === undefined ? 'pending' : tool.error ? 'failed' : 'done'
  return (
    <div className={`chat-tool ${state} ${open ? 'open' : ''}`}>
      <div className="chat-tool-head" onClick={() => setOpen(!open)}>
        <span className="chat-chev">{open ? '▾' : '▸'}</span>
        <span className="chat-tool-name">{tool.name}</span>
        <span
          className={`chat-tool-what ${file ? 'link' : ''}`}
          onClick={(e) => {
            if (!file) return
            e.stopPropagation()
            A.openFile(file, Number(i.offset) || undefined)
          }}
        >
          {what}
        </span>
        {state === 'pending' && <span className="run-dot running" />}
        {state === 'failed' && <span className="chat-tool-err">failed</span>}
      </div>
      {open && (
        <div className="chat-tool-body">
          {diff ? (
            <Diff text={diff} />
          ) : typeof i.content === 'string' ? (
            <pre className="chat-pre">{i.content}</pre>
          ) : (
            <pre className="chat-pre">{typeof i.command === 'string' ? i.command : JSON.stringify(i, null, 2)}</pre>
          )}
          {tool.result !== undefined && tool.result.trim() !== '' && <pre className={`chat-pre chat-result ${tool.error ? 'error' : ''}`}>{tool.result}</pre>}
        </div>
      )}
    </div>
  )
}

const ItemView = memo(function ItemView({ item, root }: { item: C.Item; root: string }) {
  switch (item.kind) {
    case 'user':
      return (
        <div className="chat-user">
          {item.images && (
            <div className="chat-images">
              {item.images.map((url, i) => (
                <img key={i} src={url} alt="" />
              ))}
            </div>
          )}
          {item.text}
        </div>
      )
    case 'text':
      return <Markdown text={item.text} root={root} />
    case 'tool':
      return <ToolCard tool={item} root={root} />
    case 'note':
      return <div className={`chat-note ${item.error ? 'error' : ''}`}>{item.text}</div>
  }
})

function Elapsed({ since }: { since?: number }) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(t)
  }, [])
  const s = since ? Math.max(0, Math.round((now - since) / 1000)) : 0
  return <>{s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${s % 60}s`}</>
}

/** A conversation with Claude Code, drawn with the interface font instead of in a terminal. */
export default function ChatPane({ tab, active }: { tab: S.ChatTab; active: boolean }) {
  const project = S.useProjectId()
  const root = S.useProject((p) => (S.isConnected(p.conn) ? p.conn.hello.root : '/'))
  const chat = C.useChat(tab.id)
  // As wide as a centered file, so switching tabs doesn't move the text.
  const width = S.useStore((s) => Math.ceil(s.settings.maxColumns * charWidth(s.settings.fontFamily, s.settings.fontSize)) + 12)
  const [text, setText] = useState('')
  const [shown, setShown] = useState(PAGE)
  const input = useRef<HTMLTextAreaElement>(null)
  const scroller = useRef<HTMLDivElement>(null)
  const pinned = useRef(true)
  const held = useRef(false)
  const box = useRef<HTMLDivElement>(null)
  const [images, setImages] = useState<C.Image[]>([])
  const [dropping, setDropping] = useState(false)

  /** Types text at the caret, with a space on either side when it touches a word. */
  const insert = (s: string) => {
    const el = input.current
    if (!el) return
    const at = el.selectionStart ?? el.value.length
    const end = el.selectionEnd ?? at
    const before = el.value.slice(0, at)
    const after = el.value.slice(end)
    const piece = (before && !/\s$/.test(before) ? ' ' : '') + s + (after && !/^\s/.test(after) ? ' ' : '')
    setText(before + piece + after)
    if (tab.preview) A.keepTab(tab.id)
    el.focus()
    requestAnimationFrame(() => el.setSelectionRange(at + piece.length, at + piece.length))
  }

  const attach = (pending: Promise<C.Image>[]) => {
    if (tab.preview) A.keepTab(tab.id)
    for (const p of pending)
      p.then((img) => setImages((all) => [...all, img])).catch((err) => toast(`Couldn't add the image: ${errorText(err)}`, 'error'))
  }

  /** Paths dropped in: pictures are attached, anything else is typed as its path. */
  const dropIn = (paths: string[], files: boolean) => {
    const pics = files ? paths.filter((p) => C.imageType(p)) : []
    if (pics.length) attach(pics.map((p) => C.imageFile(project, p)))
    const rest = paths.filter((p) => !pics.includes(p))
    if (rest.length) insert(rest.map((p) => relative(p, root)).join(' '))
    else input.current?.focus()
  }
  const latest = useRef(dropIn)
  useLayoutEffect(() => {
    latest.current = dropIn
  })

  useEffect(() => C.ensure(tab.id, project, tab.session), [tab.id, project, tab.session])
  useEffect(() => register(tab.id, { focus: () => input.current?.focus(), drop: (paths) => latest.current(paths, false) }), [tab.id])

  // Files dragged in from Finder (a screenshot's thumbnail, say).
  useEffect(() => {
    let webview
    try {
      webview = getCurrentWebview()
    } catch {
      return
    }
    let off: (() => void) | undefined
    let live = true
    const over = (q: { x: number; y: number }) => {
      const el = box.current
      const hit = document.elementFromPoint(q.x / devicePixelRatio, q.y / devicePixelRatio)
      return Boolean(el && hit && el.contains(hit))
    }
    webview
      .onDragDropEvent(({ payload: p }) => {
        if (p.type === 'leave') return setDropping(false)
        const inside = over(p.position)
        if (p.type !== 'drop') return setDropping(inside)
        setDropping(false)
        if (inside && p.paths.length) latest.current(p.paths, true)
      })
      .then((f) => (live ? (off = f) : f()))
      .catch(() => {})
    return () => {
      live = false
      off?.()
    }
  }, [])
  useEffect(() => {
    if (active) requestAnimationFrame(() => input.current?.focus())
  }, [active])

  const items = chat?.items ?? none
  const working = chat?.state === 'working'

  // Stays at the bottom as Claude writes, unless scrolled up to read. Only the user unpins it (wheel or
  // trackpad up, dragging the scrollbar, keys); content growing after a scroll mustn't look like scrolling up.
  useLayoutEffect(() => {
    const el = scroller.current
    if (el && pinned.current) el.scrollTop = el.scrollHeight
  }, [items, chat?.draft, chat?.state])
  useEffect(() => {
    const el = scroller.current
    if (!el) return
    const stick = () => {
      if (pinned.current) el.scrollTop = el.scrollHeight
    }
    // Markdown, code and images can grow after React has drawn them, and the box shrinks as the input grows.
    const ro = new ResizeObserver(stick)
    ro.observe(el)
    if (el.firstElementChild) ro.observe(el.firstElementChild)
    const down = () => (held.current = true)
    const up = () => (held.current = false)
    window.addEventListener('pointerdown', down, true)
    window.addEventListener('pointerup', up, true)
    return () => {
      ro.disconnect()
      window.removeEventListener('pointerdown', down, true)
      window.removeEventListener('pointerup', up, true)
    }
  }, [])

  // The input grows with its text, up to 300 px. One line keeps its natural height (no inline height), so it
  // follows the font even if that changes after the measure: a height taken at startup, before the settings'
  // font or the font file arrived, left the input squashed. Measured again on show, resize and font load.
  const fitInput = () => {
    const el = input.current
    if (!el) return
    el.style.height = ''
    if (el.scrollHeight <= el.clientHeight + 1) return
    const cs = getComputedStyle(el)
    const extra = cs.boxSizing === 'border-box' ? el.offsetHeight - el.clientHeight : -parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom)
    el.style.height = `${Math.min(el.scrollHeight + extra, 300)}px`
  }
  const fitLatest = useRef(fitInput)
  useLayoutEffect(() => {
    fitLatest.current = fitInput
  })
  useLayoutEffect(() => fitLatest.current(), [text, active])
  useEffect(() => {
    const el = box.current
    if (!el) return
    const fit = () => fitLatest.current()
    const ro = new ResizeObserver(fit)
    ro.observe(el)
    void document.fonts?.ready.then(fit)
    return () => ro.disconnect()
  }, [])

  useHints(tab.id, working ? ['Enter send (queued)', '⇧Enter new line', 'Esc stop'] : ['Enter send', '⇧Enter new line'])

  const ready = Boolean(text.trim() || images.length)
  const send = () => {
    if (!ready) return
    A.keepTab(tab.id)
    if (!tab.title) S.updateTab(tab.id, { title: text.trim().split('\n')[0].slice(0, 40) || 'Image' })
    pinned.current = true
    C.send(tab.id, text, images)
    setText('')
    setImages([])
  }

  const onPaste = (e: React.ClipboardEvent) => {
    const files = [...e.clipboardData.files].filter((f) => f.type.startsWith('image/'))
    if (!files.length) return
    e.preventDefault()
    attach(files.map(C.toImage))
  }

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      send()
    } else if (e.key === 'Escape' && working) {
      e.preventDefault()
      C.interrupt(tab.id)
    }
  }

  const hidden = Math.max(0, items.length - shown)
  return (
    <div className={`chat ${dropping ? 'dropping' : ''}`} ref={box} style={{ '--w': `${width}px` } as React.CSSProperties}>
      <div
        className="chat-scroll"
        ref={scroller}
        onScroll={(e) => {
          const el = e.currentTarget
          if (el.scrollHeight - el.scrollTop - el.clientHeight < 40) pinned.current = true
          else if (held.current) pinned.current = false
        }}
        onWheel={(e) => {
          if (e.deltaY < 0) pinned.current = false
        }}
        onKeyDown={(e) => {
          if (['ArrowUp', 'PageUp', 'Home'].includes(e.key) || (e.key === ' ' && e.shiftKey)) pinned.current = false
        }}
      >
        <div className="chat-column">
          {hidden > 0 && (
            <div className="chat-more">
              <span className="run-btn" onClick={() => setShown(shown + PAGE)}>
                Show {Math.min(hidden, PAGE)} earlier of {hidden}
              </span>
            </div>
          )}
          {chat?.state === 'loading' && <div className="chat-note">Reading the session…</div>}
          {!items.length && chat?.state === 'idle' && <div className="chat-empty">Claude Code in {basename(root) || root}</div>}
          {items.slice(hidden).map((item, i) => (
            <ItemView key={hidden + i} item={item} root={root} />
          ))}
          {chat?.draft && <Markdown text={chat.draft} root={root} />}
          {working && (
            <div className="chat-working">
              <span className="run-dot running" />
              Working… <Elapsed since={chat?.started} />
            </div>
          )}
        </div>
      </div>
      <div className="chat-compose">
        {images.length > 0 && (
          <div className="chat-column chat-images chat-attached">
            {images.map((img, i) => (
              <span key={i} className="chat-image">
                <img src={`data:${img.type};base64,${img.data}`} alt="" />
                <span className="chat-image-x" title="Remove" onMouseDown={(e) => (e.preventDefault(), setImages((all) => all.filter((_, j) => j !== i)))}>
                  ×
                </span>
              </span>
            ))}
          </div>
        )}
        <div className="chat-column chat-box">
          <textarea
            ref={input}
            value={text}
            rows={1}
            spellCheck={false}
            placeholder={working ? 'Claude is working. Type to queue a message' : chat?.session ? 'Reply to Claude' : 'Ask Claude'}
            onChange={(e) => {
              setText(e.target.value)
              if (tab.preview) A.keepTab(tab.id)
            }}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
          />
          {working ? (
            <span className="run-btn" title="Stop (Esc)" onMouseDown={(e) => (e.preventDefault(), C.interrupt(tab.id))}>
              Stop
            </span>
          ) : (
            <span className={`run-btn primary ${ready ? '' : 'dim'}`} title="Send (Enter)" onMouseDown={(e) => (e.preventDefault(), send())}>
              Send
            </span>
          )}
        </div>
      </div>
    </div>
  )
}
