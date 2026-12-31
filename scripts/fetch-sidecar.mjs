// Tải llama-server (bản phát hành chính thức của llama.cpp, đã ghim phiên bản và SHA256)
// rồi đặt vào src-tauri/binaries để Tauri đóng gói cùng bộ cài.
//
//   node scripts/fetch-sidecar.mjs                     → theo máy đang chạy
//   node scripts/fetch-sidecar.mjs x86_64-pc-windows-msvc
import { createHash } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const TAG = 'b13368' // = llama.cpp v1.2.0
const TARGETS = {
  'aarch64-apple-darwin': {
    asset: `llama-${TAG}-bin-macos-arm64.tar.gz`,
    sha256: '615d610946ca893197d29d6fe4fced29db4a65aafc06c6883617902cdf8b066c',
  },
  'x86_64-pc-windows-msvc': {
    asset: `llama-${TAG}-bin-win-vulkan-x64.zip`,
    sha256: '77549767d85ad0fa04d8c5823394baad7b24ee032e2f444b065c65d51e125a07',
  },
}
// Runtime Visual C++ mà các DLL của llama.cpp cần. Kèm sẵn để người dùng không phải tự cài.
const VC_RUNTIME = ['msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll']

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const outDir = path.join(root, 'src-tauri', 'binaries')

const hostTarget = {
  'darwin-arm64': 'aarch64-apple-darwin',
  'win32-x64': 'x86_64-pc-windows-msvc',
}[`${process.platform}-${process.arch}`]
const target = process.argv[2] ?? hostTarget
const spec = TARGETS[target]
if (!spec) {
  console.error(`Chưa hỗ trợ target "${target ?? `${process.platform}-${process.arch}`}".`)
  console.error(`Các target có sẵn: ${Object.keys(TARGETS).join(', ')}`)
  process.exit(1)
}

const platform = target.includes('windows') ? 'windows' : 'macos'
const libDir = path.join(outDir, platform)
const exeOut = path.join(outDir, `llama-server-${target}${platform === 'windows' ? '.exe' : ''}`)
const stamp = path.join(outDir, `${platform}.version`)
const stampValue = `${TAG} ${spec.sha256}`

const installed = fs.existsSync(exeOut) && fs.existsSync(stamp)
if (installed && fs.readFileSync(stamp, 'utf8') === stampValue) {
  console.log(`llama-server ${TAG} (${target}) đã có sẵn.`)
  process.exit(0)
}

const url = `https://github.com/ggml-org/llama.cpp/releases/download/${TAG}/${spec.asset}`
console.log(`Đang tải ${url}`)
const res = await fetch(url)
if (!res.ok) throw new Error(`Tải thất bại: HTTP ${res.status}`)
const archive = Buffer.from(await res.arrayBuffer())
const actual = createHash('sha256').update(archive).digest('hex')
if (actual !== spec.sha256) throw new Error(`SHA256 không khớp.\n  cần: ${spec.sha256}\n  có:  ${actual}`)

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'asksheet-sidecar-'))
try {
  const archivePath = path.join(tmp, spec.asset)
  const extracted = path.join(tmp, 'out')
  fs.writeFileSync(archivePath, archive)
  fs.mkdirSync(extracted)
  if (process.platform !== 'win32' && spec.asset.endsWith('.zip')) {
    execFileSync('unzip', ['-qo', archivePath, '-d', extracted])
  } else {
    // Trên Windows phải gọi đúng bsdtar của hệ thống; tar của Git Bash không đọc được .zip.
    const tar =
      process.platform === 'win32'
        ? path.join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe')
        : 'tar'
    execFileSync(tar, ['-xf', archivePath, '-C', extracted])
  }

  const files = fs
    .readdirSync(extracted, { recursive: true, withFileTypes: true })
    .filter((entry) => !entry.isDirectory())
    .map((entry) => path.join(entry.parentPath, entry.name))
  const find = (name) => {
    const hit = files.find((file) => path.basename(file) === name)
    if (!hit) throw new Error(`Không thấy ${name} trong ${spec.asset}`)
    return hit
  }

  fs.rmSync(libDir, { recursive: true, force: true })
  fs.mkdirSync(libDir, { recursive: true })
  if (platform === 'windows') installWindows(files, find)
  else installMac(find)
  fs.writeFileSync(stamp, stampValue)
} finally {
  fs.rmSync(tmp, { recursive: true, force: true })
}
console.log(`Xong: ${path.relative(root, exeOut)}`)

function installMac(find) {
  const source = find('llama-server')
  // Chỉ lấy các dylib mà llama-server thật sự link tới, đúng tên trong @rpath.
  const libs = [...execFileSync('otool', ['-L', source], { encoding: 'utf8' }).matchAll(/@rpath\/(\S+\.dylib)/g)]
  for (const [, name] of libs) {
    fs.copyFileSync(fs.realpathSync(find(name)), path.join(libDir, name))
  }
  fs.copyFileSync(source, exeOut)
  fs.chmodSync(exeOut, 0o755)
  // Trong .app: exe nằm ở Contents/MacOS, dylib nằm ở Contents/Frameworks.
  execFileSync('install_name_tool', ['-add_rpath', '@executable_path/../Frameworks', exeOut], { stdio: 'pipe' })
  execFileSync('codesign', ['--force', '--sign', '-', exeOut], { stdio: 'pipe' })
}

function installWindows(files, find) {
  // Bỏ DLL của các công cụ dòng lệnh khác và backend RPC (không dùng qua mạng).
  const skip = /^(llama-(?!server-impl|common).*-impl|ggml-rpc)\.dll$/i
  for (const file of files) {
    const name = path.basename(file)
    if (/\.dll$/i.test(name) && !skip.test(name)) fs.copyFileSync(file, path.join(libDir, name))
  }
  fs.copyFileSync(find('llama-server.exe'), exeOut)

  if (process.platform !== 'win32') {
    console.warn('Cảnh báo: chỉ lấy được Visual C++ Runtime khi chạy trên Windows; bộ cài build từ đây sẽ thiếu nó.')
    return
  }
  const redist = findVcRedist()
  for (const name of VC_RUNTIME) fs.copyFileSync(path.join(redist, name), path.join(libDir, name))
}

/** Thư mục Microsoft.VC*.CRT: bản được phép phân phối kèm ứng dụng. */
function findVcRedist() {
  const vswhere = path.join(
    process.env['ProgramFiles(x86)'] ?? 'C:\\Program Files (x86)',
    'Microsoft Visual Studio\\Installer\\vswhere.exe',
  )
  const install = execFileSync(vswhere, ['-latest', '-products', '*', '-property', 'installationPath'], {
    encoding: 'utf8',
  }).trim()
  const base = path.join(install, 'VC', 'Redist', 'MSVC')
  const versions = fs
    .readdirSync(base)
    .filter((name) => /^\d/.test(name))
    .sort((a, b) => b.localeCompare(a, undefined, { numeric: true }))
  for (const version of versions) {
    const x64 = path.join(base, version, 'x64')
    if (!fs.existsSync(x64)) continue
    const crt = fs.readdirSync(x64).find((name) => /^Microsoft\.VC\d+\.CRT$/i.test(name))
    if (crt) return path.join(x64, crt)
  }
  throw new Error(`Không tìm thấy Visual C++ Redistributable trong ${base}`)
}
