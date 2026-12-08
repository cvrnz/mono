import { useEffect, useRef, useState } from 'react'
import * as A from '../lib/actions'
import type { ClaudeSession } from '../lib/agent'
import { errorText } from '../lib/bridge'
import * as C from '../lib/claude'
import { useHints } from '../lib/hints'
import { register } from '../lib/panes'
import * as S from '../lib/store'
import Icon from './Icon'

type Row = { kind: 'new' } | { kind: 'chat'; tab: string; title: string; live?: C.Chat } | { kind: 'session'; session: ClaudeSession; live?: C.Chat }

function ago(ms: number, now: number): string {
  const s = Math.max(0, Math.round((now - ms) / 1000))
  if (s < 60) return 'now'
  if (s < 3600) return `${Math.floor(s / 60)}m`
  if (s < 86400) return `${Math.floor(s / 3600)}h`
  if (s < 7 * 86400) return `${Math.floor(s / 86400)}d`
  return new Date(ms).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

function Dot({ chat }: { chat?: C.Chat }) {
  if (!chat?.proc) return <span className="chat-dot" />
  return <span className={`run-dot ${chat.state === 'working' ? 'running' : 'done'}`} title={chat.state === 'working' ? 'Working' : 'Open in Mono'} />
}

/** The Claude sidebar: this folder's Claude Code sessions, newest first. */
export default function ClaudeSide({ tab, active }: { tab: S.ClaudeTab; active: boolean }) {
  const project = S.useProjectId()
  const root = S.useProject((p) => (S.isConnected(p.conn) ? p.conn.hello.root : null))
  const tabs = S.useProject((p) => p.tabs)
  const names = S.useStore((s) => s.settings.chatNames)
  const viewing = S.useStore((s) => {
    const t = s.tabs.find((x) => x.id === s.active)
    return t?.kind === 'chat' ? t.id : null
  })
  C.useVersion()
  const turns = C.useTurns()
  const [list, setList] = useState<ClaudeSession[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [cursor, setCursor] = useState(0)
  const [now, setNow] = useState(() => Date.now())
  const side = useRef<HTMLDivElement>(null)

  useEffect(() => register(tab.id, { focus: () => side.current?.focus() }), [tab.id])

  // Sessions change on disk as Claude works here or in a terminal, so read them again while shown.
  useEffect(() => {
    if (!active || !root) return
    let live = true
    const load = () =>
      C.sessions(project, root).then(
        (l) => {
          if (!live) return
          setList(l)
          setError(null)
          setNow(Date.now())
        },
        (e) => live && setError(errorText(e)),
      )
    load()
    const t = setInterval(load, 10_000)
    return () => {
      live = false
      clearInterval(t)
    }
  }, [active, root, project, turns])

  // Open tabs show the name Claude gives a session once it has one.
  useEffect(() => {
    for (const t of tabs) {
      if (t.kind !== 'chat' || !t.session) continue
      const title = list?.find((x) => x.id === t.session)?.title
      if (title && title !== t.title) S.updateTab(t.id, { title })
    }
  }, [list, tabs])

  const chatTabs = tabs.filter((t): t is S.ChatTab => t.kind === 'chat')
  const tabOf = (session: string) => chatTabs.find((t) => t.session === session)
  const known = new Set(list?.map((x) => x.id))
  const rows: Row[] = [
    { kind: 'new' },
    ...chatTabs.filter((t) => !t.session || !known.has(t.session)).map((t): Row => ({ kind: 'chat', tab: t.id, title: S.chatName(t) ?? 'New chat', live: C.chatOf(t.id) })),
    ...(list ?? []).map((session): Row => {
      const t = tabOf(session.id)
      return { kind: 'session', session, live: t && C.chatOf(t.id) }
    }),
  ]
  const at = Math.min(cursor, rows.length - 1)
  const row = rows[at]

  const open = (r: Row | undefined, opts: A.OpenOptions = {}) => {
    if (r?.kind === 'new') A.newChat()
    else if (r?.kind === 'chat') A.activate(r.tab)
    else if (r?.kind === 'session') A.openChat(r.session.id, r.session.title, opts)
  }

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.metaKey || e.ctrlKey || e.altKey) return
    const k = e.key
    const move = (n: number) => setCursor(Math.max(0, Math.min(rows.length - 1, n)))
    if (k === 'j' || k === 'ArrowDown') move(at + 1)
    else if (k === 'k' || k === 'ArrowUp') move(at - 1)
    else if (k === 'g' || k === 'Home') move(0)
    else if (k === 'G' || k === 'End') move(rows.length - 1)
    else if (k === 'Enter' || k === 'o') open(row)
    else if (k === ' ') open(row, { preview: true, focus: false })
    else if (k === 'n' || k === 'a') A.newChat()
    else if (k === 's' && row?.kind !== 'new' && row?.live?.proc) C.stop(row.live.tab)
    else if (k === 'r' && row?.kind === 'chat') void C.askRename({ tab: row.tab }, row.title === 'New chat' ? '' : row.title)
    else if (k === 'r' && row?.kind === 'session') void C.askRename({ session: row.session.id }, names?.[row.session.id] ?? row.session.title)
    else return
    e.preventDefault()
    e.stopPropagation()
  }

  useEffect(() => {
    side.current?.querySelector('.row.selected')?.scrollIntoView({ block: 'nearest' })
  }, [at])

  useHints(tab.id, ['j/k move', 'Enter open', 'Space preview', 'n new chat', ...(row?.kind === 'chat' || row?.kind === 'session' ? ['r rename'] : []), ...(row?.kind !== 'new' && row?.live?.proc ? ['s stop'] : [])])

  const select = (i: number) => () => setCursor(i)

  return (
    <div className="run-side claude-side" ref={side} tabIndex={0} onKeyDown={onKeyDown}>
      <div className="run-section run-list">
        <div className="scm-title run-title">
          Sessions
          <span className="icon-btn run-title-add" title="New chat (n)" onMouseDown={(e) => (e.preventDefault(), A.newChat())}>
            <Icon name="plus" />
          </span>
        </div>
        <div className="scm-rows">
          {rows.map((r, i) => {
            const selected = i === at ? 'selected' : ''
            if (r.kind === 'new') {
              return (
                <div key="new" className={`row run-row dim ${selected}`} onMouseDown={select(i)} onClick={() => A.newChat()}>
                  <Icon name="plus" className="run-play run-add" />
                  New chat
                </div>
              )
            }
            const id = r.kind === 'chat' ? r.tab : r.session.id
            const title = r.kind === 'chat' ? r.title : (names?.[r.session.id] ?? r.session.title)
            const tabId = r.kind === 'chat' ? r.tab : tabOf(r.session.id)?.id
            return (
              <div
                key={id}
                className={`row run-row ${selected} ${tabId && tabId === viewing ? 'viewing' : ''}`}
                title={title}
                onMouseDown={select(i)}
                onClick={() => open(r, { preview: true })}
                onDoubleClick={() => open(r)}
              >
                <Dot chat={r.live} />
                <span className="name">{title}</span>
                {r.kind === 'session' && <span className="when dim">{ago(r.session.updated, now)}</span>}
                {r.live?.proc && (
                  <span className="run-actions">
                    <span className="icon-btn" title="Stop Claude (s)" onClick={(e) => (e.stopPropagation(), C.stop(r.live!.tab))}>
                      <Icon name="stop" />
                    </span>
                  </span>
                )}
              </div>
            )
          })}
          {error && <div className="row dim run-empty" title={error}>{error}</div>}
          {list?.length === 0 && !chatTabs.length && <div className="row dim run-empty">No sessions in this folder yet</div>}
        </div>
      </div>
    </div>
  )
}
