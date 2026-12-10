/**
 * 轻量零依赖 ISO/IEC 18004 QR Code 编码器（Byte 模式，ECC Level H，支持 Version 1–6）。
 * 用于「下载手机端」弹窗在本地离线生成真实可扫码的矩阵（30% 纠错能力，中心可安全叠放微型平台标）。
 */

interface VersionSpec {
  version: number
  size: number
  totalCodewords: number
  ecPerBlock: number
  blocks: Array<{ count: number; dataCodewords: number }>
  alignmentCenters: number[]
}

const SPECS_H: VersionSpec[] = [
  { version: 1, size: 21, totalCodewords: 26, ecPerBlock: 17, blocks: [{ count: 1, dataCodewords: 9 }], alignmentCenters: [] },
  { version: 2, size: 25, totalCodewords: 44, ecPerBlock: 28, blocks: [{ count: 1, dataCodewords: 16 }], alignmentCenters: [6, 18] },
  { version: 3, size: 29, totalCodewords: 70, ecPerBlock: 22, blocks: [{ count: 2, dataCodewords: 13 }], alignmentCenters: [6, 22] },
  { version: 4, size: 33, totalCodewords: 100, ecPerBlock: 16, blocks: [{ count: 4, dataCodewords: 9 }], alignmentCenters: [6, 26] },
  { version: 5, size: 37, totalCodewords: 134, ecPerBlock: 22, blocks: [{ count: 2, dataCodewords: 11 }, { count: 2, dataCodewords: 12 }], alignmentCenters: [6, 30] },
  { version: 6, size: 41, totalCodewords: 172, ecPerBlock: 28, blocks: [{ count: 4, dataCodewords: 15 }], alignmentCenters: [6, 34] },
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
      for (let i = 0; i < ecLen; i++) {
        rem[i] ^= gfMul(gen[i + 1], factor)
      }
    }
  }
  return rem
}

function encodeDataCodewords(bytes: Uint8Array, capacity: number): Uint8Array {
  const bits: number[] = []
  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bits.push((val >>> i) & 1)
  }
  pushBits(0b0100, 4)
  pushBits(bytes.length, 8)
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

function interleaveCodewords(data: Uint8Array, spec: VersionSpec): Uint8Array {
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
    for (const block of ecBlocks) {
      result[pos++] = block[i]
    }
  }
  return result
}

function formatBitsH(mask: number): number {
  const data = (0b10 << 3) | (mask & 0b111)
  let rem = data << 10
  for (let i = 14; i >= 10; i--) {
    if (rem & (1 << i)) rem ^= 0x537 << (i - 10)
  }
  return ((data << 10) | rem) ^ 0x5412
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
    case 7: return (((r + c) % 2) + ((r * c) % 3)) % 2 === 0
    default: return false
  }
}

function penaltyScore(grid: boolean[][]): number {
  const n = grid.length
  let score = 0
  for (let r = 0; r < n; r++) {
    let run = 1
    for (let c = 1; c < n; c++) {
      if (grid[r][c] === grid[r][c - 1]) {
        run++
        if (run === 5) score += 3
        else if (run > 5) score += 1
      } else run = 1
    }
  }
  for (let c = 0; c < n; c++) {
    let run = 1
    for (let r = 1; r < n; r++) {
      if (grid[r][c] === grid[r - 1][c]) {
        run++
        if (run === 5) score += 3
        else if (run > 5) score += 1
      } else run = 1
    }
  }
  for (let r = 0; r < n - 1; r++) {
    for (let c = 0; c < n - 1; c++) {
      const v = grid[r][c]
      if (v === grid[r][c + 1] && v === grid[r + 1][c] && v === grid[r + 1][c + 1]) score += 3
    }
  }
  let dark = 0
  for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (grid[r][c]) dark++
  const ratio = (dark * 100) / (n * n)
  score += Math.floor(Math.abs(ratio - 50) / 5) * 10
  return score
}

export interface QrMatrix {
  size: number
  modules: boolean[][]
}

export function encodeQrMatrix(text: string): QrMatrix {
  const bytes = new TextEncoder().encode(text)
  const spec = SPECS_H.find(s => {
    const cap = s.blocks.reduce((sum, g) => sum + g.count * g.dataCodewords, 0)
    return bytes.length + 2 <= cap
  })
  if (!spec) throw new Error(`QR payload too long (${bytes.length} bytes)`)

  const dataCapacity = spec.blocks.reduce((sum, g) => sum + g.count * g.dataCodewords, 0)
  const dataCodewords = encodeDataCodewords(bytes, dataCapacity)
  const finalCodewords = interleaveCodewords(dataCodewords, spec)

  const n = spec.size
  const isFn: boolean[][] = Array.from({ length: n }, () => Array<boolean>(n).fill(false))
  const base: boolean[][] = Array.from({ length: n }, () => Array<boolean>(n).fill(false))

  const setFn = (r: number, c: number, dark: boolean) => {
    if (r < 0 || r >= n || c < 0 || c >= n) return
    isFn[r][c] = true
    base[r][c] = dark
  }

  const drawFinder = (top: number, left: number) => {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const r = top + dr
        const c = left + dc
        if (r < 0 || r >= n || c < 0 || c >= n) continue
        const inOuter = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6
        const onBorder = dr === 0 || dr === 6 || dc === 0 || dc === 6
        const inCore = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4
        setFn(r, c, inOuter && (onBorder || inCore))
      }
    }
  }
  drawFinder(0, 0)
  drawFinder(0, n - 7)
  drawFinder(n - 7, 0)

  for (let i = 8; i < n - 8; i++) {
    setFn(6, i, i % 2 === 0)
    setFn(i, 6, i % 2 === 0)
  }

  for (const r of spec.alignmentCenters) {
    for (const c of spec.alignmentCenters) {
      if ((r === 6 && c === 6) || (r === 6 && c === n - 7) || (r === n - 7 && c === 6)) continue
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          const dist = Math.max(Math.abs(dr), Math.abs(dc))
          setFn(r + dr, c + dc, dist !== 1)
        }
      }
    }
  }

  for (let i = 0; i <= 8; i++) {
    if (i !== 6) {
      setFn(8, i, false)
      setFn(i, 8, false)
    }
  }
  for (let i = 0; i < 8; i++) setFn(8, n - 1 - i, false)
  for (let i = 0; i < 7; i++) setFn(n - 1 - i, 8, false)
  setFn(4 * spec.version + 9, 8, true)

  const rawGrid = base.map(row => [...row])
  let bitIdx = 0
  const totalBits = finalCodewords.length * 8
  let upward = true
  for (let right = n - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5
    for (let step = 0; step < n; step++) {
      const r = upward ? n - 1 - step : step
      for (let dx = 0; dx < 2; dx++) {
        const c = right - dx
        if (isFn[r][c]) continue
        let bit = false
        if (bitIdx < totalBits) {
          const byte = finalCodewords[bitIdx >> 3]
          bit = ((byte >>> (7 - (bitIdx & 7))) & 1) === 1
          bitIdx++
        }
        rawGrid[r][c] = bit
      }
    }
    upward = !upward
  }

  const placeFormat = (grid: boolean[][], mask: number) => {
    const bits = formatBitsH(mask)
    const bitAt = (i: number) => ((bits >>> i) & 1) === 1
    for (let i = 0; i <= 5; i++) grid[i][8] = bitAt(i)
    grid[7][8] = bitAt(6)
    grid[8][8] = bitAt(7)
    grid[8][7] = bitAt(8)
    for (let i = 9; i < 15; i++) grid[8][14 - i] = bitAt(i)
    for (let i = 0; i < 8; i++) grid[8][n - 1 - i] = bitAt(i)
    for (let i = 8; i < 15; i++) grid[n - 15 + i][8] = bitAt(i)
  }

  let bestScore = Infinity
  let bestGrid = rawGrid

  for (let mask = 0; mask < 8; mask++) {
    const candidate = rawGrid.map((row, r) =>
      row.map((val, c) => (isFn[r][c] ? val : maskBit(mask, r, c) ? !val : val)),
    )
    placeFormat(candidate, mask)
    const score = penaltyScore(candidate)
    if (score < bestScore) {
      bestScore = score
      bestGrid = candidate
    }
  }
  return { size: n, modules: bestGrid }
}

/** 按距离中心点把二维码模块分成 5 层同心环，用于翻转到位时的丝滑波纹显影。 */
export function buildQrRingPaths(url: string): { size: number; rings: string[] } {
  const { size, modules } = encodeQrMatrix(url)
  const center = (size - 1) / 2
  const maxDist = Math.hypot(center, center)
  const rings = ['', '', '', '', '']
  for (let r = 0; r < size; r++) {
    for (let c = 0; c < size; c++) {
      if (!modules[r][c]) continue
      const dist = Math.hypot(r - center, c - center)
      const bucket = Math.min(4, Math.floor((dist / maxDist) * 5))
      rings[bucket] += `M${c},${r}h1v1h-1z`
    }
  }
  return { size, rings }
}
