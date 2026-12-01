import { Button, Spinner } from '@heroui/react'
import { useState } from 'react'
import { closeProject, connect, forget } from '../lib/connection'
import { basename } from '../lib/paths'
import * as S from '../lib/store'
import Icon from './Icon'

function describe(t: S.Target) {
  return basename(t.folder)
}

function details(t: S.Target) {
  return `this computer · ${t.folder}`
}

export default function ConnectScreen() {
  const conn = S.useStore((s) => s.conn)
  const recents = S.useStore((s) => s.settings.recents)
  const others = S.useStore((s) => s.projects.length > 1)

  const [localFolder, setLocalFolder] = useState('')

  const busy = conn.state === 'connecting'
  const shownError = conn.state === 'idle' ? (conn.error ?? '') : ''

  const openLocal = () => {
    if (busy) return
    connect(S.localTarget(localFolder.trim() || '~'))
  }

  const openRecent = (t: S.Target) => {
    if (busy) return
    connect(t)
  }

  const onEnter = (fn: () => void) => (e: React.KeyboardEvent) => {
    if (e.key === 'Enter') {
      e.preventDefault()
      fn()
    }
  }

  return (
    <div className="connect">
      <div className="connect-inner">
        <h1>Mono</h1>
        <div className="sub">Edit the files in a folder on this computer.</div>
        {others && (
          <div className="row-fields">
            <Button size="sm" variant="tertiary" onPress={() => closeProject(S.get().project)}>
              Cancel
            </Button>
          </div>
        )}

        {busy && (
          <div className="status">
            <Spinner size="sm" /> {conn.status}
          </div>
        )}
        {shownError && <div className="error">{shownError}</div>}

        {recents.length > 0 && (
          <>
            <h2>Recent</h2>
            <div className="pick-list">
              {recents.map((t) => (
                <div key={`${t.kind}/${describe(t)}/${t.folder}`} className="pick" onClick={() => openRecent(t)}>
                  <span className="name">{describe(t)}</span>
                  <span className="meta">{details(t)}</span>
                  <span
                    className="x icon-btn"
                    title="Forget"
                    onClick={(e) => {
                      e.stopPropagation()
                      forget(t)
                    }}
                  >
                    <Icon name="close" />
                  </span>
                </div>
              ))}
            </div>
          </>
        )}

        <h2>This computer</h2>
        <div className="label">Folder</div>
        <div className="row-fields">
          <div className="field">
            <input
              className="text-input"
              placeholder="Default: your home folder (~)"
              value={localFolder}
              spellCheck={false}
              onChange={(e) => setLocalFolder(e.target.value)}
              onKeyDown={onEnter(openLocal)}
            />
          </div>
          <Button variant="primary" isDisabled={busy} onPress={openLocal}>
            Connect
          </Button>
        </div>
      </div>
    </div>
  )
}
