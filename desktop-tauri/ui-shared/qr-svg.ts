/**
 * 轻量零依赖 ISO/IEC 18004 QR Code 编码器（Byte 模式，ECC Level M，支持 Version 1–16，最多 450 字节 UTF-8）。
 * 供桌面端、网页端和移动端在本地离线将登录扫码链接绘制为二维码图片，避免向外部泄露访问记录。
 */

interface QrVersionSpec {
  version: number
  size: number
  totalCodewords: number
  ecPerBlock: number
  blocks: Array<{ count: number; dataCodewords: number }>
  alignmentCenters: number[]
}

const SPECS_M: QrVersionSpec[] = [
  { version: 1, size: 21, totalCodewords: 26, ecPerBlock: 10, blocks: [{ count: 1, dataCodewords: 16 }], alignmentCenters: [] },
  { version: 2, size: 25, totalCodewords: 44, ecPerBlock: 16, blocks: [{ count: 1, dataCodewords: 28 }], alignmentCenters: [6, 18] },
  { version: 3, size: 29, totalCodewords: 70, ecPerBlock: 26, blocks: [{ count: 1, dataCodewords: 44 }], alignmentCenters: [6, 22] },
  { version: 4, size: 33, totalCodewords: 100, ecPerBlock: 18, blocks: [{ count: 2, dataCodewords: 32 }], alignmentCenters: [6, 26] },
  { version: 5, size: 37, totalCodewords: 134, ecPerBlock: 24, blocks: [{ count: 2, dataCodewords: 43 }], alignmentCenters: [6, 30] },
  { version: 6, size: 41, totalCodewords: 172, ecPerBlock: 16, blocks: [{ count: 4, dataCodewords: 27 }], alignmentCenters: [6, 34] },
  { version: 7, size: 45, totalCodewords: 196, ecPerBlock: 18, blocks: [{ count: 4, dataCodewords: 31 }], alignmentCenters: [6, 22, 38] },
  { version: 8, size: 49, totalCodewords: 242, ecPerBlock: 22, blocks: [{ count: 2, dataCodewords: 38 }, { count: 2, dataCodewords: 39 }], alignmentCenters: [6, 24, 42] },
  { version: 9, size: 53, totalCodewords: 292, ecPerBlock: 22, blocks: [{ count: 3, dataCodewords: 36 }, { count: 2, dataCodewords: 37 }], alignmentCenters: [6, 26, 46] },
  { version: 10, size: 57, totalCodewords: 346, ecPerBlock: 26, blocks: [{ count: 4, dataCodewords: 43 }, { count: 1, dataCodewords: 44 }], alignmentCenters: [6, 28, 50] },
  { version: 11, size: 61, totalCodewords: 404, ecPerBlock: 30, blocks: [{ count: 1, dataCodewords: 50 }, { count: 4, dataCodewords: 51 }], alignmentCenters: [6, 30, 54] },
  { version: 12, size: 65, totalCodewords: 466, ecPerBlock: 22, blocks: [{ count: 6, dataCodewords: 36 }, { count: 2, dataCodewords: 37 }], alignmentCenters: [6, 32, 58] },
  { version: 13, size: 69, totalCodewords: 532, ecPerBlock: 22, blocks: [{ count: 8, dataCodewords: 37 }, { count: 1, dataCodewords: 38 }], alignmentCenters: [6, 34, 62] },
  { version: 14, size: 73, totalCodewords: 581, ecPerBlock: 24, blocks: [{ count: 4, dataCodewords: 40 }, { count: 5, dataCodewords: 41 }], alignmentCenters: [6, 26, 46, 66] },
  { version: 15, size: 77, totalCodewords: 655, ecPerBlock: 24, blocks: [{ count: 5, dataCodewords: 41 }, { count: 5, dataCodewords: 42 }], alignmentCenters: [6, 26, 48, 70] },
  { version: 16, size: 81, totalCodewords: 733, ecPerBlock: 28, blocks: [{ count: 7, dataCodewords: 45 }, { count: 3, dataCodewords: 46 }], alignmentCenters: [6, 26, 50, 74] },
]

const GF_EXP = new Uint8Array(512)
const GF_LOG = new Uint8Array(256)
{
  let x = 1
  for (let i = 0; i < 255; i++) {
    GF_EXP[i] = x
    GF_LOG[x] = i
    x <<= 1
    if (x & 0x100) x ^= 0x11d
  }
  for (let i = 255; i < 512; i++) GF_EXP[i] = GF_EXP[i - 255]
}

function gfMul(a: number, b: number): number {
  return a === 0 || b === 0 ? 0 : GF_EXP[GF_LOG[a] + GF_LOG[b]]
}

function rsGenerator(degree: number): Uint8Array {
  let poly = new Uint8Array([1])
  for (let i = 0; i < degree; i++) {
    const next = new Uint8Array(poly.length + 1)
    const factor = GF_EXP[i]
    for (let j = 0; j < poly.length; j++) {
      next[j] ^= poly[j]
      next[j + 1] ^= gfMul(poly[j], factor)
    }
    poly = next
  }
  return poly
}

function rsRemainder(data: Uint8Array, ecLen: number): Uint8Array {
  const gen = rsGenerator(ecLen)
  const rem = new Uint8Array(ecLen)
  for (const byte of data) {
    const factor = byte ^ rem[0]
    rem.copyWithin(0, 1)
    rem[ecLen - 1] = 0
    if (factor !== 0) {
      for (let i = 0; i < ecLen; i++) rem[i] ^= gfMul(gen[i + 1], factor)
    }
  }
  return rem
}

function dataCapacity(spec: QrVersionSpec): number {
  return spec.blocks.reduce((sum, group) => sum + group.count * group.dataCodewords, 0)
}

function encodeDataCodewords(bytes: Uint8Array, version: number, capacity: number): Uint8Array {
  const bits: number[] = []
  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bits.push((val >>> i) & 1)
  }
  pushBits(0b0100, 4)
  pushBits(bytes.length, version >= 10 ? 16 : 8)
  for (const b of bytes) pushBits(b, 8)
  const maxBits = capacity * 8
  const term = Math.min(4, maxBits - bits.length)
  for (let i = 0; i < term; i++) bits.push(0)
  while (bits.length % 8 !== 0) bits.push(0)
  const out = new Uint8Array(capacity)
  let idx = 0
  for (let i = 0; i < bits.length; i += 8) {
    let v = 0
    for (let b = 0; b < 8; b++) v = (v << 1) | bits[i + b]
    out[idx++] = v
  }
  let toggle = true
  while (idx < capacity) {
    out[idx++] = toggle ? 0xec : 0x11
    toggle = !toggle
  }
  return out
}

function interleaveCodewords(data: Uint8Array, spec: QrVersionSpec): Uint8Array {
  const dataBlocks: Uint8Array[] = []
  const ecBlocks: Uint8Array[] = []
  let offset = 0
  for (const group of spec.blocks) {
    for (let i = 0; i < group.count; i++) {
      const slice = data.subarray(offset, offset + group.dataCodewords)
      offset += group.dataCodewords
      dataBlocks.push(slice)
      ecBlocks.push(rsRemainder(slice, spec.ecPerBlock))
    }
  }
  const result = new Uint8Array(spec.totalCodewords)
  let pos = 0
  const maxDataLen = Math.max(...dataBlocks.map(b => b.length))
  for (let i = 0; i < maxDataLen; i++) {
    for (const block of dataBlocks) {
      if (i < block.length) result[pos++] = block[i]
    }
  }
  for (let i = 0; i < spec.ecPerBlock; i++) {
    for (const block of ecBlocks) result[pos++] = block[i]
  }
  return result
}

function formatBitsM(mask: number): number {
  const data = (0b00 << 3) | (mask & 0b111)
  let rem = data << 10
  for (let i = 4; i >= 0; i--) {
    if ((rem >>> (i + 10)) & 1) rem ^= 0x537 << i
  }
  return ((data << 10) | rem) ^ 0x5412
}

function versionBits(version: number): number {
  let rem = version << 12
  for (let i = 5; i >= 0; i--) {
    if ((rem >>> (i + 12)) & 1) rem ^= 0x1f25 << i
  }
  return (version << 12) | rem
}

function maskBit(mask: number, r: number, c: number): boolean {
  switch (mask) {
    case 0: return (r + c) % 2 === 0
    case 1: return r % 2 === 0
    case 2: return c % 3 === 0
    case 3: return (r + c) % 3 === 0
    case 4: return (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0
    case 5: return ((r * c) % 2) + ((r * c) % 3) === 0
    case 6: return (((r * c) % 2) + ((r * c) % 3)) % 2 === 0
    default: return (((r + c) % 2) + ((r * c) % 3)) % 2 === 0
  }
}

function buildBaseMatrix(spec: QrVersionSpec): { modules: Uint8Array; isFunc: Uint8Array } {
  const n = spec.size
  const modules = new Uint8Array(n * n)
  const isFunc = new Uint8Array(n * n)
  const setFunc = (r: number, c: number, dark: boolean) => {
    if (r < 0 || c < 0 || r >= n || c >= n) return
    const idx = r * n + c
    modules[idx] = dark ? 1 : 0
    isFunc[idx] = 1
  }
  const drawFinder = (top: number, left: number) => {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const dark = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6
          && (dr === 0 || dr === 6 || dc === 0 || dc === 6 || (dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4))
        setFunc(top + dr, left + dc, dark)
      }
    }
  }
  drawFinder(0, 0)
  drawFinder(0, n - 7)
  drawFinder(n - 7, 0)

  for (let i = 8; i < n - 8; i++) {
    setFunc(6, i, i % 2 === 0)
    setFunc(i, 6, i % 2 === 0)
  }

  for (const r of spec.alignmentCenters) {
    for (const c of spec.alignmentCenters) {
      if (isFunc[r * n + c]) continue
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          const dist = Math.max(Math.abs(dr), Math.abs(dc))
          setFunc(r + dr, c + dc, dist !== 1)
        }
      }
    }
  }

  for (let i = 0; i < 9; i++) {
    if (!isFunc[8 * n + i]) setFunc(8, i, false)
    if (!isFunc[i * n + 8]) setFunc(i, 8, false)
  }
  for (let i = 0; i < 8; i++) {
    setFunc(8, n - 1 - i, false)
    setFunc(n - 1 - i, 8, false)
  }
  setFunc(n - 8, 8, true)

  if (spec.version >= 7) {
    const bits = versionBits(spec.version)
    for (let i = 0; i < 18; i++) {
      const dark = ((bits >>> i) & 1) === 1
      const a = n - 11 + (i % 3)
      const b = Math.floor(i / 3)
      setFunc(a, b, dark)
      setFunc(b, a, dark)
    }
  }

  return { modules, isFunc }
}

function writeFormat(modules: Uint8Array, n: number, mask: number): void {
  const bits = formatBitsM(mask)
  const coords1: Array<[number, number]> = [
    [8, 0], [8, 1], [8, 2], [8, 3], [8, 4], [8, 5], [8, 7], [8, 8],
    [7, 8], [5, 8], [4, 8], [3, 8], [2, 8], [1, 8], [0, 8],
  ]
  const coords2: Array<[number, number]> = [
    [n - 1, 8], [n - 2, 8], [n - 3, 8], [n - 4, 8], [n - 5, 8], [n - 6, 8], [n - 7, 8],
    [8, n - 8], [8, n - 7], [8, n - 6], [8, n - 5], [8, n - 4], [8, n - 3], [8, n - 2], [8, n - 1],
  ]
  for (let i = 0; i < 15; i++) {
    const dark = ((bits >>> (14 - i)) & 1) === 1 ? 1 : 0
    const [r1, c1] = coords1[i]
    const [r2, c2] = coords2[i]
    modules[r1 * n + c1] = dark
    modules[r2 * n + c2] = dark
  }
}

function penaltyScore(modules: Uint8Array, n: number): number {
  let score = 0
  for (let r = 0; r < n; r++) {
    let run = 1
    for (let c = 1; c < n; c++) {
      if (modules[r * n + c] === modules[r * n + c - 1]) {
        run++
        if (run === 5) score += 3
        else if (run > 5) score += 1
      } else run = 1
    }
  }
  for (let c = 0; c < n; c++) {
    let run = 1
    for (let r = 1; r < n; r++) {
      if (modules[r * n + c] === modules[(r - 1) * n + c]) {
        run++
        if (run === 5) score += 3
        else if (run > 5) score += 1
      } else run = 1
    }
  }
  for (let r = 0; r < n - 1; r++) {
    for (let c = 0; c < n - 1; c++) {
      const v = modules[r * n + c]
      if (v === modules[r * n + c + 1] && v === modules[(r + 1) * n + c] && v === modules[(r + 1) * n + c + 1]) {
        score += 3
      }
    }
  }
  let darkCount = 0
  for (let i = 0; i < modules.length; i++) darkCount += modules[i]
  const ratio = Math.abs((darkCount * 100) / (n * n) - 50)
  score += Math.floor(ratio / 5) * 10
  return score
}

export function encodeQrMatrix(text: string): { size: number; modules: Uint8Array } | null {
  const bytes = new TextEncoder().encode(text)
  if (bytes.length === 0 || bytes.length > 450) return null
  const spec = SPECS_M.find(candidate => {
    const cap = dataCapacity(candidate)
    const maxBytes = candidate.version >= 10 ? cap - 3 : cap - 2
    return bytes.length <= maxBytes
  })
  if (!spec) return null

  const codewords = interleaveCodewords(encodeDataCodewords(bytes, spec.version, dataCapacity(spec)), spec)
  const { modules: base, isFunc } = buildBaseMatrix(spec)
  const n = spec.size

  let bitIdx = 0
  const totalBits = codewords.length * 8
  let upward = true
  for (let right = n - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5
    for (let step = 0; step < n; step++) {
      const r = upward ? n - 1 - step : step
      for (let colOffset = 0; colOffset < 2; colOffset++) {
        const c = right - colOffset
        if (isFunc[r * n + c]) continue
        let bit = 0
        if (bitIdx < totalBits) {
          bit = (codewords[bitIdx >>> 3] >>> (7 - (bitIdx & 7))) & 1
          bitIdx++
        }
        base[r * n + c] = bit
      }
    }
    upward = !upward
  }

  let bestMask = 0
  let bestScore = Number.POSITIVE_INFINITY
  let bestModules = base
  for (let mask = 0; mask < 8; mask++) {
    const candidate = new Uint8Array(base)
    for (let r = 0; r < n; r++) {
      for (let c = 0; c < n; c++) {
        if (!isFunc[r * n + c] && maskBit(mask, r, c)) candidate[r * n + c] ^= 1
      }
    }
    writeFormat(candidate, n, mask)
    const score = penaltyScore(candidate, n)
    if (score < bestScore) {
      bestScore = score
      bestMask = mask
      bestModules = candidate
    }
  }
  void bestMask
  return { size: n, modules: bestModules }
}

export function qrTextToDataUrl(text: string): string {
  const encoded = encodeQrMatrix(text)
  if (!encoded) return ''
  const { size, modules } = encoded
  const quiet = 4
  const total = size + quiet * 2
  const parts: string[] = []
  for (let r = 0; r < size; r++) {
    let c = 0
    while (c < size) {
      if (!modules[r * size + c]) {
        c++
        continue
      }
      const start = c
      while (c < size && modules[r * size + c]) c++
      parts.push(`M${start + quiet} ${r + quiet}h${c - start}v1h-${c - start}z`)
    }
  }
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${total} ${total}" shape-rendering="crispEdges"><rect width="${total}" height="${total}" fill="#fff"/><path d="${parts.join('')}" fill="#000"/></svg>`
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
}
