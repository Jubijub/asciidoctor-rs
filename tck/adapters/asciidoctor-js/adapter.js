#!/usr/bin/env node
// AsciiDoc TCK adapter for Asciidoctor.js (the native JS port, @asciidoctor/core >= 4).
//
// Reads a TCK request ({ contents, path, type }) as JSON on stdin and writes the
// ASG for it as JSON on stdout. See ../../README.adoc for how the AST is mapped.
//
// Asciidoctor.js is loaded from the source checkout given by ASCIIDOCTOR_JS_DIR
// (default: ../../../../asciidoctor.js relative to this file), so no npm install
// is required.

import process from 'node:process'
import fs from 'node:fs'
import fsp from 'node:fs/promises'
import os from 'node:os'
import ospath from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { text as readStream } from 'node:stream/consumers'

const HERE = ospath.dirname(fileURLToPath(import.meta.url))
const ASCIIDOCTOR_JS_DIR = ospath.resolve(process.env.ASCIIDOCTOR_JS_DIR ?? ospath.join(HERE, '../../../../asciidoctor.js'))
const { load, ConverterBase, AbstractNode, Parser, PreprocessorReader, Cursor } = await importAsciidoctor()

// Converted inline nodes are encoded in the substituted text as
// <OPEN <index> SEP> <converted children> <CLOSE>, where <index> points into the
// converter's table of inline nodes. A numeric index survives any substitution
// that runs after the node is converted (replacements, macros, post replacements).
// The < and > around the markers stand for those of the HTML tags: the substitutions
// that run later see them as they would see the tags.
const OPEN = ''
const SEP = ''
const CLOSE = ''
const MARKER_START_RX = new RegExp(`<${OPEN}(\\d+)${SEP}>`)

const QUOTE_VARIANTS = { strong: 'strong', emphasis: 'emphasis', monospaced: 'code', mark: 'mark' }
const DELIMITER_RX = /^(-{4,}|\.{4,}|={4,}|\*{4,}|_{4,}|\+{4,}|\/{4,}|~{4,}|--|\|={3,}|[,:!]={3,}|`{3,}.*)$/
const METADATA_LINE_RX = /^(?:|\[.*\]|\.[^.\s].*|\/\/(?!\/).*)$/
const SINGLE_LINE_CONDITIONAL_RX = /^ifn?def::[^[]*\[(.+)\]$/
const DLIST_TERM_RX = /^(?:.*?)(:{2,4}|;;)(?:[ \t]|$)/
const HEADER_DERIVED_ATTRS =
  /^(?:doctitle|authors|authorcount|(?:author|authorinitials|firstname|middlename|lastname|email)(?:_\d+)?|revnumber|revdate|revremark)$/
const INTERNAL_BLOCK_ATTRS = new Set(['style', 'id', 'role', 'title', 'reftext', 'options', 'attribute_entries', 'cloaked-context', 'subs', 'tabsize', 'linenums', 'language', 'name', 'textlabel'])

class AsgInlineConverter extends ConverterBase {
  constructor (backend, opts) {
    super(backend, opts)
    this.nodes = []
  }

  encode (node, text) {
    return `<${OPEN}${this.nodes.push(node) - 1}${SEP}>${text ?? ''}<${CLOSE}>`
  }

  convert_inline_quoted (node) {
    const variant = QUOTE_VARIANTS[node.type]
    // superscript, subscript, curved quotes, unquoted: not in the ASG yet, so text, with the
    // quotation marks of curved quotes (as character references, as in HTML)
    if (!variant) {
      const quotes = CURVED_QUOTES[node.type]
      return quotes ? `${quotes[0]}${node.text}${quotes[1]}` : node.text
    }
    return this.encode({ name: 'span', type: 'inline', variant, form: 'constrained' }, node.text)
  }

  // The target is decoded like the text: it is the URL or reference, not its HTML form.
  convert_inline_anchor (node) {
    switch (node.type) {
      case 'link':
        return this.encode({ name: 'ref', type: 'inline', variant: 'link', target: decodeText(node.target) }, node.text)
      case 'xref':
        return this.encode(
          { name: 'ref', type: 'inline', variant: 'xref', target: decodeText(node.getAttribute('refid') ?? node.target) },
          node.text ?? ''
        )
      // inline anchors and bibliography anchors have no ASG node yet: the text HTML shows
      case 'ref':
        return ''
      case 'bibref':
        return `[${node.getReftext() ?? node.getId()}]`
      default:
        return node.text ?? ''
    }
  }

  convert_inline_break (node) {
    return node.text
  }

  convert_inline_callout (node) {
    return `&lt;${node.text}&gt;`
  }

  convert_inline_button (node) {
    return node.text
  }

  convert_inline_kbd (node) {
    return (node.getAttribute('keys') ?? []).join('+')
  }

  convert_inline_menu (node) {
    return [node.getAttribute('menu'), ...(node.getAttribute('submenus') ?? []), node.getAttribute('menuitem')]
      .filter((it) => it != null)
      .join(' > ')
  }

  convert_inline_footnote (node) {
    return node.text ?? ''
  }

  convert_inline_image (node) {
    return node.getAttribute('alt') ?? ''
  }

  convert_inline_indexterm (node) {
    return node.type === 'visible' ? node.text : ''
  }
}

// Asciidoctor does not keep the constrained/unconstrained distinction on the
// quoted Inline node, so record it from the scope passed to convertQuotedText.
// The first marker in the returned string is the one this call created.
const convertQuotedText = AbstractNode.prototype.convertQuotedText
AbstractNode.prototype.convertQuotedText = async function (args, type, scope) {
  const result = await convertQuotedText.call(this, args, type, scope)
  const m = MARKER_START_RX.exec(result)
  if (m) this.document.converter.nodes[Number(m[1])].form = scope
  return result
}

// Record the attribute entries of the document header, in the order they're
// processed; that's the information the ASG `attributes` property carries.
const parseDocumentHeader = Parser.parseDocumentHeader
const storeAttribute = Parser.storeAttribute
let headerAttributes = null
Parser.parseDocumentHeader = async function (reader, document, headerOnly) {
  headerAttributes = document.headerAttributeEntries = {}
  try {
    return await parseDocumentHeader.call(this, reader, document, headerOnly)
  } finally {
    headerAttributes = null
  }
}
Parser.storeAttribute = function (name, value, doc, attrs, opts) {
  const result = storeAttribute.call(this, name, value, doc, attrs, opts)
  if (headerAttributes && doc && Array.isArray(result)) headerAttributes[result[0]] = result[1] ?? null
  return result
}

const CURVED_QUOTES = { double: ['&#8220;', '&#8221;'], single: ['&#8216;', '&#8217;'] }

// Character references in the converted text: the special characters, and the numeric ones
// that replacements (and the source) give. Other named ones are left as is.
function decodeText (text) {
  return text.replace(/&(?:(lt|gt|amp)|#(\d+)|#x([0-9a-fA-F]+));/g, (_, named, dec, hex) =>
    named ? ({ lt: '<', gt: '>', amp: '&' })[named] : String.fromCodePoint(dec ? parseInt(dec, 10) : parseInt(hex, 16)))
}

// Turn a substituted string containing markers into an array of ASG inlines.
function parseInlines (str, nodes) {
  let pos = 0
  const parseSeq = () => {
    const result = []
    let text = ''
    const flush = () => {
      if (text) result.push({ name: 'text', type: 'string', value: decodeText(text) })
      text = ''
    }
    while (pos < str.length) {
      const ch = str[pos]
      if (ch === '<' && str[pos + 1] === OPEN) {
        flush()
        const sep = str.indexOf(SEP, pos)
        const node = { ...nodes[Number(str.slice(pos + 2, sep))] }
        pos = sep + 2
        node.inlines = parseSeq()
        pos += 3 // skip <CLOSE>
        result.push(node)
      } else if (ch === '<' && str[pos + 1] === CLOSE) {
        break
      } else {
        text += ch
        pos++
      }
    }
    flush()
    return result
  }
  return parseSeq()
}

class AsgBuilder {
  constructor (doc) {
    this.doc = doc
    this.sourceLines = doc.getSourceLines() ?? []
    this.fileLines = new Map()
  }

  // The lines of the file a block comes from: the document, or an included file.
  // NOTE: with a lines= or tag= include, Asciidoctor numbers the selected lines in sequence,
  // so the line numbers don't match the file past a gap.
  linesOf (node) {
    const file = node.file
    if (file == null) return this.sourceLines
    if (!this.fileLines.has(file)) {
      let lines = []
      try {
        lines = fs.readFileSync(file, 'utf8').split(/\r?\n/)
      } catch {}
      this.fileLines.set(file, lines)
    }
    return this.fileLines.get(file)
  }

  inlines (str) {
    return str == null || str === '' ? [] : parseInlines(str, this.doc.converter.nodes)
  }

  // The line at which a block starts. Inside a list item, Asciidoctor's lineno can point at
  // the block's metadata lines ([source,js], .Title) or a blank line before it, so skip those.
  sourceLine (node) {
    const lineno = node.lineno
    if (lineno == null) return undefined
    // A block whose first line comes from an include (a delimited block around an include
    // directive) gets the line before the first line of the included file: it starts on the
    // line before the include directive in the document.
    // With a tag= or lines= include, the lines are numbered from the first one selected, so a
    // verbatim block (whose content holds no other block) from an included file starts there
    // too when a delimiter comes right before the include directive.
    const path = node.sourceLocation?.path
    if (path != null && (lineno < 1 || ['listing', 'literal', 'pass'].includes(node.context))) {
      const idx = this.sourceLines.findIndex((l) => l.startsWith('include::') && this.doc.subAttributes(l).includes(path))
      if (idx > 0 && (lineno < 1 || DELIMITER_RX.test(this.sourceLines[idx - 1].trimEnd()))) return this.sourceLines[idx - 1]
    }
    const lines = this.linesOf(node)
    let idx = lineno - 1
    while (lines[idx] != null && METADATA_LINE_RX.test(lines[idx].trimEnd()) && lines[idx + 1] != null) idx++
    return lines[idx]
  }

  // Asciidoctor does not keep the delimiter or the form of a block; recover
  // them from the source line at which the block starts.
  formOf (node) {
    let line = this.sourceLine(node)
    if (line != null) {
      // a delimiter given by a single-line conditional, e.g. ifdef::asciidoctor[--]
      const conditional = SINGLE_LINE_CONDITIONAL_RX.exec(line.trimEnd())
      if (conditional) line = conditional[1]
      const m = DELIMITER_RX.exec(line.trimEnd())
      if (m && !['simple', 'empty'].includes(node.contentModel)) return { form: 'delimited', delimiter: m[1] }
      if (node.context === 'literal' && /^[ \t]/.test(line)) return { form: 'indented' }
    }
    return { form: 'paragraph' }
  }

  async document () {
    const doc = this.doc
    const asg = { name: 'document', type: 'block' }
    const headerAttributes = doc.headerAttributeEntries ?? {}
    const hasHeader = doc.hasHeader()
    if (hasHeader || Object.keys(headerAttributes).length) {
      asg.attributes = Object.fromEntries(
        Object.entries(headerAttributes).filter(([name]) => !HEADER_DERIVED_ATTRS.test(name))
      )
    }
    if (hasHeader) {
      await doc.header.precomputeTitle?.()
      const header = { title: this.inlines(doc.header.title) }
      const authors = doc.getAuthors().map((author) =>
        Object.fromEntries(
          Object.entries({
            fullname: author.getName(),
            initials: author.getInitials(),
            firstname: author.getFirstName(),
            middlename: author.getMiddleName(),
            lastname: author.getLastName(),
            address: author.getEmail(),
          }).filter(([, val]) => val != null)
        )
      )
      if (authors.length) header.authors = authors
      asg.header = header
    }
    asg.blocks = await this.blocks(doc.getBlocks())
    return asg
  }

  async blocks (blocks) {
    const result = []
    for (const block of blocks) {
      // the preamble is a construct of Asciidoctor, not of the language
      if (block.context === 'preamble') result.push(...(await this.blocks(block.getBlocks())))
      else result.push(await this.block(block))
    }
    return result
  }

  async common (node, asg) {
    if (node.id != null) asg.id = node.id
    await node.precomputeTitle?.()
    if (node.context !== 'section' && node.context !== 'floating_title' && node.hasTitle?.()) {
      asg.title = this.inlines(node.title)
    }
    const metadata = this.metadata(node)
    if (metadata) asg.metadata = metadata
    return asg
  }

  metadata (node) {
    const attributes = {}
    const options = []
    for (const [key, val] of Object.entries(node.getAttributes())) {
      if (val == null) continue
      if (key.endsWith('-option')) options.push(key.slice(0, -7))
      else if (/^\d+$/.test(key)) attributes[`$${key}`] = String(val)
      // Asciidoctor turns some values into numbers (e.g. the start of an ordered list)
      else if (!INTERNAL_BLOCK_ATTRS.has(key) && (typeof val === 'string' || Number.isInteger(val))) attributes[key] = String(val)
    }
    const roles = node.getRoles()
    if (!Object.keys(attributes).length && !options.length && !roles.length) return
    return { attributes, options, roles }
  }

  async block (node) {
    // attribute entries in the body take effect when the block is converted
    this.doc.playbackAttributes(node.attributes)
    const asg = { name: node.context, type: 'block' }
    switch (node.context) {
      case 'section':
        Object.assign(asg, { name: 'section', title: this.inlines(node.title), level: node.level })
        await this.common(node, asg)
        asg.blocks = await this.blocks(node.getBlocks())
        return asg
      case 'floating_title':
        Object.assign(asg, { name: 'heading', title: this.inlines(node.title), level: node.level })
        return this.common(node, asg)
      case 'paragraph':
        await this.common(node, asg)
        asg.inlines = this.inlines(await node.content())
        return asg
      case 'listing':
      case 'literal':
      case 'pass':
      case 'stem':
      case 'verse':
        Object.assign(asg, this.formOf(node))
        await this.common(node, asg)
        asg.inlines = this.inlines(await node.content())
        return asg
      case 'admonition': {
        const form = this.formOf(node)
        Object.assign(asg, form, { variant: node.getAttribute('name') })
        await this.common(node, asg)
        asg.blocks =
          node.getContentModel() === 'compound'
            ? await this.blocks(node.getBlocks())
            : [{ name: 'paragraph', type: 'block', inlines: this.inlines(await node.content()) }]
        return asg
      }
      case 'example':
      case 'sidebar':
      case 'open':
      case 'quote':
      {
        // A styled paragraph ([quote], [sidebar], ...) has simple content and no
        // child blocks; per SDR-003 its text becomes a paragraph inside the block.
        const form = this.formOf(node)
        Object.assign(asg, form)
        await this.common(node, asg)
        asg.blocks =
          node.getContentModel() === 'compound'
            ? await this.blocks(node.getBlocks())
            : [{ name: 'paragraph', type: 'block', inlines: this.inlines(await node.content()) }]
        return asg
      }
      case 'ulist':
      case 'olist':
      case 'colist': {
        const items = node.getItems()
        asg.name = 'list'
        asg.variant = { ulist: 'unordered', olist: 'ordered', colist: 'callout' }[node.context]
        asg.marker = items[0]?.getMarker()
        await this.common(node, asg)
        asg.items = []
        for (const item of items) {
          const itemAsg = { name: 'listItem', type: 'block', marker: item.getMarker(), principal: this.inlines(item.getText()) }
          await this.common(item, itemAsg)
          const blocks = await this.blocks(item.getBlocks())
          if (blocks.length) itemAsg.blocks = blocks
          asg.items.push(itemAsg)
        }
        return asg
      }
      case 'dlist': {
        asg.items = []
        for (const [terms, desc] of node.getItems()) {
          const itemAsg = { name: 'dlistItem', type: 'block', marker: DLIST_TERM_RX.exec(this.sourceLine(terms[0]) ?? '')?.[1] }
          itemAsg.terms = terms.map((term) => this.inlines(term.getText()))
          if (desc) {
            if (desc.getText()) itemAsg.principal = this.inlines(desc.getText())
            const blocks = await this.blocks(desc.getBlocks())
            if (blocks.length) itemAsg.blocks = blocks
          }
          asg.items.push(itemAsg)
        }
        asg.marker = asg.items[0]?.marker
        return this.common(node, asg)
      }
      case 'thematic_break':
      case 'page_break':
        Object.assign(asg, { name: 'break', variant: node.context === 'page_break' ? 'page' : 'thematic' })
        return this.common(node, asg)
      case 'image':
      case 'video':
      case 'audio':
        Object.assign(asg, { form: 'macro', target: node.getAttribute('target') })
        return this.common(node, asg)
      case 'toc':
        asg.form = 'macro'
        return this.common(node, asg)
      default: // e.g. table, which the ASG schema does not define yet
        Object.assign(asg, this.formOf(node))
        return this.common(node, asg)
    }
  }
}

async function importAsciidoctor () {
  const mod = await import(pathToFileURL(ospath.join(ASCIIDOCTOR_JS_DIR, 'packages/core/src/index.js')).href)
  const { Parser } = await import(pathToFileURL(ospath.join(ASCIIDOCTOR_JS_DIR, 'packages/core/src/parser.js')).href)
  // Cursor is not part of the public index
  const { Cursor } = await import(pathToFileURL(ospath.join(ASCIIDOCTOR_JS_DIR, 'packages/core/src/reader.js')).href)
  return { ...mod, Parser, Cursor }
}

// Runs only the preprocessor over the request contents and returns the output
// line stream, each line with the source path and line number it comes from.
// Asciidoctor's own PreprocessorReader does the work: after peekLine has
// processed any directives ahead of the next line, the cursor points at it.
async function preprocess (request, options) {
  const doc = await load('', { ...options, parse: false })
  const reader = new PreprocessorReader(doc, request.contents, new Cursor(null, '.', request.path), { normalize: true })
  const lines = []
  while (await reader.hasMoreLines()) {
    const cursor = reader.cursor
    lines.push({ text: await reader.readLine(), path: cursor.path, line: cursor.lineno })
  }
  return { lines }
}

async function main () {
  const request = JSON.parse(await readStream(process.stdin))
  // the TCK passes attribute values as strings, true (set) or false/null (unset)
  const requestAttributes = Object.fromEntries(
    Object.entries(request.options?.attributes ?? {}).map(([name, val]) => [name, val === true ? '' : val])
  )
  const options = {
    safe: 'safe',
    sourcemap: true,
    backend: 'tck-asg',
    converter: AsgInlineConverter,
    // section ids are only part of the ASG when given explicitly
    attributes: { sectids: null, ...requestAttributes },
  }
  const root = await writeAdditionalFiles(request.additionalFiles ?? [])
  if (root) options.base_dir = root
  let asg
  if (request.type === 'preprocessor') {
    asg = await preprocess(request, options)
  } else if (request.type === 'inline') {
    const doc = await load('', options)
    asg = parseInlines(await doc.applySubs(request.contents), doc.converter.nodes)
  } else {
    const doc = await load(request.contents, options)
    asg = await new AsgBuilder(doc).document()
  }
  if (root) await fsp.rm(root, { recursive: true })
  process.stdout.write(JSON.stringify(asg))
}

// Writes the supplemental files of the test to a directory of their own, which includes
// resolve against; returns undefined when it has none.
async function writeAdditionalFiles (files) {
  if (!files.length) return undefined
  const root = await fsp.mkdtemp(ospath.join(os.tmpdir(), 'asciidoc-tck-'))
  for (const { path, contents } of files) {
    const file = ospath.resolve(root, path)
    if (!file.startsWith(root + ospath.sep)) throw new Error(`path outside of the root of the test: ${path}`)
    await fsp.mkdir(ospath.dirname(file), { recursive: true })
    await fsp.writeFile(file, contents)
  }
  return root
}

await main()
