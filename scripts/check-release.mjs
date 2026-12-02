import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'

const { version } = JSON.parse(readFileSync(new URL('../desktop/src-tauri/tauri.conf.json', import.meta.url)))
const tag = process.env.RELEASE_TAG
if (tag !== `v${version}`) throw new Error(`Release tag 必须与桌面版本一致：期望 v${version}，得到 ${tag ?? '未指定'}`)
const rev = (ref) => execFileSync('git', ['rev-parse', '--verify', `${ref}^{commit}`], { encoding: 'utf8' }).trim()
if (rev(`refs/tags/${tag}`) !== rev('HEAD')) throw new Error(`当前提交与 Release tag ${tag} 不一致`)
