import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'

const root = new URL('../../deploy/openwrt/restore/', import.meta.url)
const source = readFileSync(new URL('www/luci-static/resources/view/fn-knock-restore.js', root), 'utf8')
const acl = JSON.parse(readFileSync(new URL('usr/share/rpcd/acl.d/luci-app-fn-knock-restore.json', root)))['luci-app-fn-knock-restore']
const executable = '/usr/libexec/fn-knock-restore'

async function page(file) {
  const calls = []
  const errors = []
  let refresh
  let status = 'idle'
  const view = runInNewContext('(function(){' + source + '})()', {
    window: { confirm: () => true },
    view: { extend: v => v },
    poll: { add: fn => { refresh = fn } },
    E: (tag, attrs, children) => ({ tag, attrs, children }),
    fs: {
      exec: async (path, [action, arg]) => {
        calls.push(action)
        assert.equal(path, executable)
        assert.ok(acl[action === 'status' ? 'read' : 'write'].file[path + ' ' + action + (arg ? ' *' : '')].includes('exec'))
        if (action === 'start') {
          assert.equal(arg, file.sha256sum)
          status = 'queued task'
        }
        if (action === 'cancel') assert.equal(arg, 'task')
        if (!status) throw new Error('Disconnected')
        return {code: 0, stdout: status}
      },
    },
    ui: {
      uploadFile: async path => {
        assert.deepEqual(acl.write['cgi-io'], ['upload'])
        assert.deepEqual(acl.write.file[path], ['write'])
        return file
      },
      addNotification: (_, msg) => errors.push(msg.children),
    },
  })
  const [, , , summary, details, buttons] = view.render().children
  const [upload, , start, , cancel] = buttons.children
  await refresh()
  return { upload, start, cancel, calls, errors, summary, details, async update(value) { status = value; await refresh() } }
}

test('upload is separate from confirmation and reconnection never replays a job', async () => {
  const p = await page({name: 'backup.knock', size: 42, sha256sum: 'a'.repeat(64)})
  assert.equal(p.start.disabled, true)
  await p.upload.onclick()
  assert.equal(p.start.disabled, false)
  assert.ok(!p.calls.includes('start'))
  await p.start.onclick()
  assert.equal(p.upload.disabled, true)
  await p.update(null)
  assert.match(p.summary.textContent, /重新连接/)
  await p.update('importing task')
  assert.equal(p.cancel.hidden, true)
  await p.update('ready task external,component\nprimary disabled\nsecond running')
  assert.match(p.details.textContent, /单独迁移/)
  assert.match(p.details.textContent, /已请求安装/)
  assert.match(p.details.textContent, /primary · 已停用/)
  assert.match(p.details.textContent, /second · 进程已启动，等待连接/)
  assert.doesNotMatch(p.details.textContent, /已连接/)
  await p.update('ready task\nsecond connected')
  assert.match(p.details.textContent, /second · 已连接/)
  assert.equal(p.calls.filter(a => a === 'start').length, 1)
  assert.deepEqual(p.errors, [])
})

test('invalid uploads are discarded and failed jobs permit retry', async () => {
  for (const file of [{ size: 0 }, { size: 134217729 }, { size: 1, name: 'other.zip' }, { size: 1, name: 'missing-hash.knock' }]) {
    const p = await page(file)
    await p.upload.onclick()
    assert.equal(p.calls.filter(a => a === 'prepare').length, 2)
    assert.ok(!p.calls.includes('cancel'))
    assert.equal(p.start.disabled, true)
    assert.equal(p.errors.length, 1)
    await p.update('error task  downloading')
    assert.match(p.details.textContent, /GitHub/)
    assert.equal(p.upload.disabled, false)
  }
})

test('cancelling an upload cannot unblock a failed new installation', async () => {
  const p = await page({name: 'backup.knock', size: 1, sha256sum: 'f'.repeat(64)})
  await p.update('failed task')
  await p.upload.onclick()
  await p.cancel.onclick()
  assert.ok(!p.calls.includes('cancel'))
  await p.update('pending task')
  await p.cancel.onclick()
  assert.ok(p.calls.includes('cancel'))
  assert.deepEqual(p.errors, [])
})
