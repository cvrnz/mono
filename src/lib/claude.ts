import { useSyncExternalStore } from 'react'
import { agentFor, onAgent, type ClaudeSession } from './agent'
import { errorText } from './bridge'
import { prompt } from './dialogs'
import { updateSettings } from './settings'
import * as S from './store'

export type Tool = { kind: 'tool'; id: string; name: string; input: any; result?: string; error?: boolean }
/** A picture sent with a message: base64 bytes and their media type. */
export type Image = { type: string; data: string }
export type Item = { kind: 'user'; text: string; images?: string[] } | { kind: 'text'; text: string } | Tool | { kind: 'note'; text: string; error?: boolean }

/** `loading` reads a saved session; `working` is waiting on Claude's reply. */
export type ChatState = 'loading' | 'idle' | 'working'

export type Chat = {
  tab: string
  project: string
  session?: string
  items: Item[]
  /** The text Claude is writing right now, until its message is complete. */
  draft: string
  state: ChatState
  /** The `claude` process this chat talks to, while one is running. */
  proc?: string
  started?: number
}

const chats = new Map<string, Chat>()
const tools = new Map<string, Map<string, number>>()
const procs = new Map<string, string>()
const stopping = new Set<string>()
const stderr = new Map<string, string[]>()
const listeners = new Set<() => void>()
let version = 0
let turns = 0

function changed() {
  version++
  listeners.forEach((l) => l())
}

function subscribe(fn: () => void) {
  listeners.add(fn)
  return () => listeners.delete(fn)
}

function update(tab: string, patch: Partial<Chat> | ((c: Chat) => Partial<Chat>)) {
  const c = chats.get(tab)
  if (!c) return
  chats.set(tab, { ...c, ...(typeof patch === 'function' ? patch(c) : patch) })
  changed()
}

export function useChat(tab: string): Chat | undefined {
  return useSyncExternalStore(subscribe, () => chats.get(tab))
}

/** Changes whenever any chat does. */
export function useVersion(): number {
  return useSyncExternalStore(subscribe, () => version)
}

/** Changes when a session starts or a reply ends, so the session list can read it again. */
export function useTurns(): number {
  return useSyncExternalStore(subscribe, () => turns)
}

export function chatOf(tab: string): Chat | undefined {
  return chats.get(tab)
}

export function liveChats(project: string): Chat[] {
  return [...chats.values()].filter((c) => c.project === project && c.proc)
}

const rootOf = (project: string) => {
  const c = S.project(project)?.conn
  return c && S.isConnected(c) ? c.hello.root : null
}

export const sessions = (project: string, root: string): Promise<ClaudeSession[]> => agentFor(project).claudeSessions(root)

function textOf(content: unknown): string {
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return ''
  return content.map((b) => (b?.type === 'text' ? b.text : b?.type === 'image' ? '[image]' : '')).filter(Boolean).join('\n')
}

/** A slash command's prompt, written by Claude Code as tags: /name args. */
function commandText(text: string): string | null {
  const name = text.match(/<command-name>([\s\S]*?)<\/command-name>/)?.[1]?.trim()
  if (!name) return null
  const args = text.match(/<command-args>([\s\S]*?)<\/command-args>/)?.[1]?.trim()
  return args ? `${name} ${args}` : name
}

const interrupted = (text: string) => text.startsWith('[Request interrupted')

/** Adds a message from Claude Code (a saved transcript entry or a live stream-json line) to a chat's items. */
function add(c: Chat, entry: any, live: boolean): Partial<Chat> {
  const items = [...c.items]
  const index = tools.get(c.tab) ?? new Map<string, number>()
  tools.set(c.tab, index)
  const push = (item: Item) => {
    if (item.kind === 'tool') index.set(item.id, items.length)
    items.push(item)
  }
  const content = entry.message?.content
  if (entry.type === 'assistant') {
    for (const b of Array.isArray(content) ? content : []) {
      if (b.type === 'text' && b.text?.trim()) push({ kind: 'text', text: b.text })
      else if (b.type === 'tool_use') push({ kind: 'tool', id: b.id, name: b.name, input: b.input ?? {} })
    }
    return { items, draft: '' }
  }
  if (entry.type === 'system' && entry.subtype === 'compact_boundary') {
    push({ kind: 'note', text: 'Conversation compacted' })
    return { items }
  }
  if (entry.type !== 'user' || entry.isMeta || entry.isCompactSummary) return {}
  if (Array.isArray(content)) {
    for (const b of content) {
      if (b.type !== 'tool_result') continue
      const at = index.get(b.tool_use_id)
      const tool = at === undefined ? undefined : items[at]
      if (tool?.kind === 'tool') items[at!] = { ...tool, result: textOf(b.content), error: Boolean(b.is_error) }
    }
  }
  const text = textOf(Array.isArray(content) ? content.filter((b: any) => b.type !== 'tool_result') : content).trim()
  if (!text) return { items }
  if (interrupted(text)) push({ kind: 'note', text: 'Interrupted' })
  else if (!live) {
    const command = commandText(text)
    if (command) push({ kind: 'user', text: command })
    else if (!text.startsWith('<')) push({ kind: 'user', text })
  }
  return { items }
}

function onLine(tab: string, line: any) {
  const c = chats.get(tab)
  if (!c) return
  switch (line.type) {
    case 'system':
      if (line.subtype === 'init' && line.session_id && line.session_id !== c.session) {
        turns++
        update(tab, { session: line.session_id })
        const t = S.get().tabs.find((x) => x.id === tab)
        S.updateTab(tab, { session: line.session_id, name: undefined })
        if (t?.kind === 'chat' && t.name) nameSession(line.session_id, t.name)
      } else if (line.subtype === 'compact_boundary') update(tab, (c) => add(c, line, true))
      return
    case 'stream_event': {
      const e = line.event
      if (line.parent_tool_use_id) return
      if (e?.type === 'message_start') update(tab, { draft: '' })
      else if (e?.type === 'content_block_delta' && e.delta?.type === 'text_delta') update(tab, (c) => ({ draft: c.draft + e.delta.text }))
      return
    }
    case 'assistant':
    case 'user':
      if (line.parent_tool_use_id) return
      update(tab, (c) => add(c, line, true))
      return
    case 'result': {
      const quiet = stopping.delete(tab)
      turns++
      const failed = line.is_error || (line.subtype && line.subtype !== 'success')
      update(tab, (c) => ({
        state: 'idle',
        draft: '',
        items: failed && !quiet ? [...c.items, { kind: 'note', text: line.result || errorName(line.subtype), error: true }] : c.items,
      }))
      return
    }
  }
}

function errorName(subtype: string | undefined): string {
  if (subtype === 'error_max_turns') return 'Claude stopped: it reached the most turns it may take'
  return `Claude stopped (${subtype ?? 'error'})`
}

let listening = false
function listen() {
  if (listening) return
  listening = true
  onAgent('claude.line', (p: { id: string; line: any }, project) => {
    const tab = procs.get(`${project}/${p.id}`)
    if (tab) onLine(tab, p.line)
  })
  onAgent('claude.stderr', (p: { id: string; text: string }, project) => {
    const key = `${project}/${p.id}`
    const lines = stderr.get(key) ?? []
    lines.push(p.text)
    stderr.set(key, lines.slice(-20))
  })
  onAgent('claude.exit', (p: { id: string; code: number }, project) => {
    const key = `${project}/${p.id}`
    const tab = procs.get(key)
    procs.delete(key)
    const why = stderr.get(key)?.join('\n').trim()
    stderr.delete(key)
    const c = tab ? chats.get(tab) : undefined
    if (!tab || !c || c.proc !== p.id) return
    const expected = stopping.delete(tab) || c.state !== 'working'
    update(tab, (c) => ({
      proc: undefined,
      state: c.state === 'loading' ? 'loading' : 'idle',
      draft: '',
      items: expected ? c.items : [...c.items, { kind: 'note', text: `Claude quit (exit code ${p.code})${why ? `\n${why}` : ''}`, error: true }],
    }))
  })
}

/** Makes the chat behind a tab, reading its saved session the first time. */
export function ensure(tab: string, project: string, session?: string) {
  if (chats.has(tab)) return
  listen()
  chats.set(tab, { tab, project, session, items: [], draft: '', state: session ? 'loading' : 'idle' })
  changed()
  const root = rootOf(project)
  if (!session || !root) return
  agentFor(project)
    .claudeTranscript(root, session)
    .then((entries) => {
      const c = chats.get(tab)
      if (!c) return
      tools.delete(tab)
      let next: Chat = { ...c, items: [] }
      for (const e of entries) next = { ...next, ...add(next, e, false) }
      // Anything sent while it was loading goes after what was there before.
      update(tab, { items: [...next.items, ...c.items], state: c.state === 'loading' ? 'idle' : c.state })
    })
    .catch((err) => update(tab, (c) => ({ state: c.state === 'loading' ? 'idle' : c.state, items: [{ kind: 'note', text: errorText(err), error: true }, ...c.items] })))
}

export async function send(tab: string, text: string, images: Image[] = []) {
  const c = chats.get(tab)
  const root = c && rootOf(c.project)
  if (!c || !root || (!text.trim() && !images.length)) return
  const urls = images.map((i) => `data:${i.type};base64,${i.data}`)
  update(tab, (c) => ({ items: [...c.items, { kind: 'user', text, images: urls.length ? urls : undefined }], state: 'working', draft: '', started: Date.now() }))
  const content = images.length
    ? [
        ...images.map((i) => ({ type: 'image', source: { type: 'base64', media_type: i.type, data: i.data } })),
        ...(text.trim() ? [{ type: 'text', text }] : []),
      ]
    : text
  const agent = agentFor(c.project)
  try {
    let proc = c.proc
    if (!proc) {
      proc = S.newId('claude')
      procs.set(`${c.project}/${proc}`, tab)
      update(tab, { proc })
      await agent.claudeStart(proc, root, c.session)
    }
    await agent.claudeSend(proc, { type: 'user', message: { role: 'user', content } })
  } catch (err) {
    update(tab, (c) => ({ state: 'idle', proc: undefined, items: [...c.items, { kind: 'note', text: errorText(err), error: true }] }))
  }
}

let requests = 0
/** Stops Claude's reply, the way Esc does in the terminal; the session keeps going. */
export function interrupt(tab: string) {
  const c = chats.get(tab)
  if (!c?.proc || c.state !== 'working') return
  stopping.add(tab)
  agentFor(c.project)
    .claudeSend(c.proc, { type: 'control_request', request_id: `mono-${++requests}`, request: { subtype: 'interrupt' } })
    .catch(() => {})
}

/** Ends a chat's `claude` process; the session stays saved and can be picked up again. */
export function stop(tab: string) {
  const c = chats.get(tab)
  if (!c?.proc) return
  stopping.add(tab)
  agentFor(c.project).claudeStop(c.proc).catch(() => {})
}

function release(tab: string) {
  const c = chats.get(tab)
  if (c?.proc) agentFor(c.project).claudeStop(c.proc).catch(() => {})
  chats.delete(tab)
  tools.delete(tab)
  stopping.delete(tab)
  changed()
}

// A chat goes with its tab: a closed tab, or a preview that another one replaced.
S.subscribe(() => {
  if (!chats.size) return
  const open = new Set(S.get().projects.flatMap((p) => p.tabs.map((t) => t.id)))
  for (const tab of chats.keys()) if (!open.has(tab)) release(tab)
})

const IMAGE_TYPES: Record<string, string> = { png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', heic: 'image/heic', tiff: 'image/tiff', tif: 'image/tiff', bmp: 'image/bmp' }

/** The media type of an image file, judged by its name, or null for other files. */
export function imageType(path: string): string | null {
  return IMAGE_TYPES[path.split('.').pop()?.toLowerCase() ?? ''] ?? null
}

const SENDABLE = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp'])
/** Longest side Claude Code itself sends; bigger pictures are scaled down to it. */
const MAX_SIDE = 2000
/** The API takes images up to 5 MB of base64, which is 3.75 MB of bytes. */
const MAX_BYTES = 3.7 * 1024 * 1024

async function base64(blob: Blob): Promise<string> {
  const url = await new Promise<string>((resolve, reject) => {
    const r = new FileReader()
    r.onload = () => resolve(String(r.result))
    r.onerror = () => reject(r.error)
    r.readAsDataURL(blob)
  })
  return url.slice(url.indexOf(',') + 1)
}

/** Makes a picture (pasted, or read from a dropped file) small enough to send, as PNG or JPEG. */
export async function toImage(blob: Blob): Promise<Image> {
  const bitmap = await createImageBitmap(blob)
  const scale = Math.min(1, MAX_SIDE / Math.max(bitmap.width, bitmap.height))
  if (scale === 1 && SENDABLE.has(blob.type) && blob.size <= MAX_BYTES) {
    bitmap.close()
    return { type: blob.type, data: await base64(blob) }
  }
  const canvas = document.createElement('canvas')
  canvas.width = Math.max(1, Math.round(bitmap.width * scale))
  canvas.height = Math.max(1, Math.round(bitmap.height * scale))
  canvas.getContext('2d')!.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
  bitmap.close()
  const encode = (type: string, quality?: number) =>
    new Promise<Blob>((resolve, reject) => canvas.toBlob((b) => (b ? resolve(b) : reject(new Error("Couldn't read the image"))), type, quality))
  let out = await encode('image/png')
  if (out.size > MAX_BYTES) out = await encode('image/jpeg', 0.85)
  return { type: out.type, data: await base64(out) }
}

/** Reads an image file from the project's computer, ready to send. */
export async function imageFile(project: string, path: string): Promise<Image> {
  const r = await agentFor(project).readBytes(path)
  if (r.tooLarge) throw new Error(`${path} is too large`)
  const bytes = Uint8Array.from(atob(r.data), (ch) => ch.charCodeAt(0))
  return toImage(new Blob([bytes], { type: imageType(path) ?? 'application/octet-stream' }))
}

function nameSession(session: string, name: string) {
  const chatNames = { ...S.get().settings.chatNames }
  if (name) chatNames[session] = name
  else delete chatNames[session]
  void updateSettings({ chatNames: Object.keys(chatNames).length ? chatNames : undefined })
}

/** Names a chat (a tab, or a session with no tab open); an empty name goes back to Claude's. */
export function rename(target: { tab?: string; session?: string }, name: string) {
  const tab = S.get().tabs.find((t): t is S.ChatTab => t.kind === 'chat' && (t.id === target.tab || (!!target.session && t.session === target.session)))
  const session = target.session ?? tab?.session
  const clean = name.trim()
  if (session) nameSession(session, clean)
  else if (tab) S.updateTab(tab.id, { name: clean || undefined })
}

/** Asks for a chat's new name, starting from what it's called now. */
export async function askRename(target: { tab?: string; session?: string }, current = '') {
  const name = await prompt('Rename chat', current, "Leave it empty to go back to Claude's name for it")
  if (name !== null) rename(target, name)
}
