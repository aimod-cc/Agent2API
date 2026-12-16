/**
 * Agent2API 前端多语言 —— 词典一致性与完整性校验脚本。
 *
 * 校验项：
 *   1. JSON 语法与结构合法性（含 zh-hant-glossary.json），禁止非字符串值或纯空白值；
 *   2. 域文件集合齐平：ja / ko / pt-BR 与 en 基准拥有完全一致的域文件，zh-Hant 无多余域文件；
 *   3. 键集合齐平：ja / ko / pt-BR 与 en 基准无缺失键、无多余废键；
 *   4. zh-Hant 人工覆盖文件不包含任何不在 en 基准中的多余键；
 *   5. 非空译文对齐：en 中已有非空译文的键，ja / ko / pt-BR 不得为空；
 *   6. 占位符完整性：所有语言非空译文的真实 {name} / {0} 占位符与源键完全一致，无 {} 空占位符损坏。
 *
 * 退出码：
 *   0 = 全部校验通过
 *   1 = 存在语法错误、缺词、多余键、空译文或占位符损坏
 */

import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const HERE = path.dirname(fileURLToPath(import.meta.url))
const SRC_DIR = path.join(HERE, 'i18n-src')
const GLOSSARY_FILE = path.join(HERE, 'zh-hant-glossary.json')

const BASE_LOCALE = 'en'
const FULL_LOCALES = ['ja', 'ko', 'pt-BR']
const OVERRIDE_LOCALE = 'zh-Hant'
const ALL_LOCALES = [BASE_LOCALE, ...FULL_LOCALES, OVERRIDE_LOCALE]
const PLURAL_SUFFIX = /#(?:zero|one|two|few|many|other)$/u

function sortStr(list) {
  return [...list].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
}

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function listDomainFiles(locale) {
  const dir = path.join(SRC_DIR, locale)
  if (!fs.existsSync(dir)) return null
  return sortStr(fs.readdirSync(dir).filter(name => name.endsWith('.json')))
}

function extractPlaceholders(text) {
  const stripped = String(text).replace(/\{\{[^{}]*\}\}/g, '')
  const names = new Set()
  for (const match of stripped.matchAll(/\{([a-zA-Z0-9_]+)\}/g)) {
    names.add(match[1])
  }
  return sortStr(names)
}

function hasEmptyBraces(text) {
  return String(text).replace(/\{\{[^{}]*\}\}/g, '').includes('{}')
}

function parseJsonFile(filePath, label, errors) {
  let raw
  try {
    raw = fs.readFileSync(filePath, 'utf8')
  } catch (err) {
    errors.syntax.push(`${label}：无法读取文件（${err.message}）`)
    return null
  }
  let parsed
  try {
    parsed = JSON.parse(raw)
  } catch (err) {
    errors.syntax.push(`${label}：JSON 语法错误（${err.message}）`)
    return null
  }
  if (!isPlainObject(parsed)) {
    errors.syntax.push(`${label}：顶层必须是 JSON 对象`)
    return null
  }
  return parsed
}

function printSection(title, items, limit = 50) {
  if (items.length === 0) return
  process.stderr.write(`\n[check] ${title}（共 ${items.length} 条）：\n`)
  for (const item of items.slice(0, limit)) {
    process.stderr.write(`  - ${item}\n`)
  }
  if (items.length > limit) {
    process.stderr.write(`  … 其余 ${items.length - limit} 条已省略\n`)
  }
}

function main() {
  const errors = {
    syntax: [],
    files: [],
    missingKeys: [],
    extraKeys: [],
    emptyValues: [],
    placeholders: [],
  }

  // 1. 校验 zh-hant-glossary.json（如存在）
  if (fs.existsSync(GLOSSARY_FILE)) {
    const glossary = parseJsonFile(GLOSSARY_FILE, 'zh-hant-glossary.json', errors)
    if (glossary) {
      for (const [k, v] of Object.entries(glossary)) {
        if (typeof v !== 'string' || !v.trim()) {
          errors.syntax.push(`zh-hant-glossary.json :: ${JSON.stringify(k)} 的值必须是非空字符串`)
        }
      }
    }
  }

  // 2. 读取基准语言 en 的域文件清单
  const baseFiles = listDomainFiles(BASE_LOCALE)
  if (!baseFiles || baseFiles.length === 0) {
    process.stderr.write(`[check] 失败：基准语言目录 i18n-src/${BASE_LOCALE} 不存在或为空\n`)
    process.exit(1)
  }
  const baseFileSet = new Set(baseFiles)

  // 3. 校验各语言目录与域文件列表
  const localeFiles = new Map([[BASE_LOCALE, baseFiles]])
  for (const locale of [...FULL_LOCALES, OVERRIDE_LOCALE]) {
    const files = listDomainFiles(locale)
    if (!files) {
      errors.files.push(`缺少语言目录：i18n-src/${locale}`)
      localeFiles.set(locale, [])
      continue
    }
    localeFiles.set(locale, files)
    const fileSet = new Set(files)
    if (locale !== OVERRIDE_LOCALE) {
      for (const f of baseFiles) {
        if (!fileSet.has(f)) errors.files.push(`${locale} 缺失域文件：${f}`)
      }
    }
    for (const f of files) {
      if (!baseFileSet.has(f)) errors.files.push(`${locale} 存在多余域文件：${f}`)
    }
  }

  // 4. 加载全部 JSON 并逐项校验
  const dicts = new Map()
  const stats = Object.fromEntries(
    ALL_LOCALES.map(locale => [locale, { files: 0, total: 0, nonEmpty: 0, empty: 0 }])
  )

  for (const locale of ALL_LOCALES) {
    const map = new Map()
    dicts.set(locale, map)
    for (const file of localeFiles.get(locale) || []) {
      const fullPath = path.join(SRC_DIR, locale, file)
      const data = parseJsonFile(fullPath, `${locale}/${file}`, errors)
      if (!data) continue
      map.set(file, data)
      stats[locale].files += 1
      for (const [key, value] of Object.entries(data)) {
        stats[locale].total += 1
        if (typeof value !== 'string') {
          errors.syntax.push(`${locale}/${file} :: ${JSON.stringify(key)} 的值不是字符串（当前为 ${typeof value}）`)
          continue
        }
        if (value === '') {
          stats[locale].empty += 1
          continue
        }
        stats[locale].nonEmpty += 1

        // 占位符一致性与损坏检查
        const baseKey = key.replace(PLURAL_SUFFIX, '')
        const expectedPh = extractPlaceholders(baseKey)
        const actualPh = extractPlaceholders(value)
        if (expectedPh.join(',') !== actualPh.join(',')) {
          errors.placeholders.push(
            `${locale}/${file} :: ${JSON.stringify(key)} 占位符不一致（期望 [${expectedPh.join(', ')}]，实际 [${actualPh.join(', ')}]）`
          )
        }
        if (!hasEmptyBraces(baseKey) && hasEmptyBraces(value)) {
          errors.placeholders.push(
            `${locale}/${file} :: ${JSON.stringify(key)} 包含损坏的空占位符 {}`
          )
        }
      }
    }
  }

  // 5. 对比 en 基准与 ja / ko / pt-BR / zh-Hant 的键集合与非空对齐
  const enMap = dicts.get(BASE_LOCALE)
  for (const file of baseFiles) {
    const enData = enMap.get(file)
    if (!enData) continue
    const enKeys = Object.keys(enData)
    const enKeySet = new Set(enKeys)

    for (const locale of FULL_LOCALES) {
      const locData = dicts.get(locale).get(file)
      if (!locData) continue
      const locKeys = Object.keys(locData)
      const locKeySet = new Set(locKeys)

      for (const key of enKeys) {
        if (!locKeySet.has(key)) {
          errors.missingKeys.push(`${locale}/${file} :: ${JSON.stringify(key)}`)
        } else if (typeof enData[key] === 'string' && enData[key] !== '' && locData[key] === '') {
          errors.emptyValues.push(`${locale}/${file} :: ${JSON.stringify(key)}（en 已有译文但 ${locale} 为空）`)
        }
      }
      for (const key of locKeys) {
        if (!enKeySet.has(key)) {
          errors.extraKeys.push(`${locale}/${file} :: ${JSON.stringify(key)}`)
        }
      }
    }

    const hantData = dicts.get(OVERRIDE_LOCALE).get(file)
    if (hantData) {
      for (const key of Object.keys(hantData)) {
        if (!enKeySet.has(key)) {
          errors.extraKeys.push(`${OVERRIDE_LOCALE}/${file} :: ${JSON.stringify(key)}`)
        }
      }
    }
  }

  // 6. 汇总输出
  const totalErrors =
    errors.syntax.length +
    errors.files.length +
    errors.missingKeys.length +
    errors.extraKeys.length +
    errors.emptyValues.length +
    errors.placeholders.length

  if (totalErrors > 0) {
    printSection('JSON 语法或结构错误', errors.syntax)
    printSection('域文件缺失或多余', errors.files)
    printSection('缺失词条（相对 en 基准）', errors.missingKeys)
    printSection('多余废键（不在 en 基准中）', errors.extraKeys)
    printSection('无效空译文', errors.emptyValues)
    printSection('占位符不一致或损坏', errors.placeholders)
    process.stderr.write(`\n[check] 校验失败：共发现 ${totalErrors} 项问题。\n`)
    process.exit(1)
  }

  process.stdout.write('[check] 多语言词典校验全部通过：\n')
  for (const locale of [BASE_LOCALE, ...FULL_LOCALES]) {
    const s = stats[locale]
    process.stdout.write(
      `  - ${locale.padEnd(7)} ${String(s.files).padStart(2)} 个域 | 共 ${s.total} 键 | 已译 ${s.nonEmpty} | 待译骨架 ${s.empty}\n`
    )
  }
  const h = stats[OVERRIDE_LOCALE]
  process.stdout.write(
    `  - ${OVERRIDE_LOCALE.padEnd(7)} ${String(h.files).padStart(2)} 个域 | 登记 ${h.total} 键 | 人工覆盖 ${h.nonEmpty}（其余由 OpenCC 自动繁转）\n`
  )
  process.stdout.write('[check] en / ja / ko / pt-BR 键集合 100% 齐平，zh-Hant 无多余废键，JSON 语法与占位符全部正常。\n')
}

main()
