#!/usr/bin/env ruby
# frozen_string_literal: true

# AsciiDoc TCK adapter for Asciidoctor (Ruby).
#
# Reads a TCK request ({ contents, path, type }) as JSON on stdin and writes the
# ASG for it as JSON on stdout. See ../../README.adoc for how the AST is mapped.
# This is a port of ../asciidoctor-js/adapter.js; keep the two in step.
#
# Asciidoctor is loaded from the source checkout given by ASCIIDOCTOR_DIR
# (default: ../../../../asciidoctor relative to this file), so no gem install
# is required.

require 'fileutils'
require 'json'
require 'tmpdir'

asciidoctor_dir = File.expand_path ENV.fetch('ASCIIDOCTOR_DIR', File.join(__dir__, '../../../../asciidoctor'))
$LOAD_PATH.unshift File.join(asciidoctor_dir, 'lib')
require 'asciidoctor'

module AsciidocTck
  # Converted inline nodes are encoded in the substituted text as
  # <OPEN <index> SEP> <converted children> <CLOSE>, where <index> points into the
  # converter's table of inline nodes. A numeric index survives any substitution
  # that runs after the node is converted (replacements, macros, post replacements).
  # The < and > around the markers stand for those of the HTML tags: the substitutions
  # that run later see them as they would see the tags.
  OPEN = ""
  SEP = ""
  CLOSE = ""
  MARKER_START_RX = /<#{OPEN}(\d+)#{SEP}>/

  QUOTE_VARIANTS = { strong: 'strong', emphasis: 'emphasis', monospaced: 'code', mark: 'mark' }
  DELIMITER_RX = %r{^(-{4,}|\.{4,}|={4,}|\*{4,}|_{4,}|\+{4,}|/{4,}|~{4,}|--|\|={3,}|[,:!]={3,}|`{3,}.*)$}
  METADATA_LINE_RX = %r{^(?:|\[.*\]|\.[^.\s].*|//(?!/).*)$}
  SINGLE_LINE_CONDITIONAL_RX = /^ifn?def::[^\[]*\[(.+)\]$/
  DLIST_TERM_RX = /^(?:.*?)(:{2,4}|;;)(?:[ \t]|$)/
  HEADER_DERIVED_ATTRS = /^(?:doctitle|authors|authorcount|(?:author|authorinitials|firstname|middlename|lastname|email)(?:_\d+)?|revnumber|revdate|revremark)$/
  INTERNAL_BLOCK_ATTRS = %w(style id role title reftext options attribute_entries cloaked-context subs tabsize linenums language name textlabel)
  ENTITIES = { 'lt' => '<', 'gt' => '>', 'amp' => '&' }

  class InlineConverter < Asciidoctor::Converter::Base
    register_for 'tck-asg'

    attr_reader :nodes

    def initialize backend, opts = {}
      super
      @nodes = []
    end

    def encode node, text
      @nodes << node
      %(<#{OPEN}#{@nodes.size - 1}#{SEP}>#{text}<#{CLOSE}>)
    end

    def convert_inline_quoted node
      # superscript, subscript, curved quotes, unquoted: not in the ASG yet, so text, with
      # the quotation marks of curved quotes (as character references, as in HTML)
      unless (variant = QUOTE_VARIANTS[node.type])
        return CURVED_QUOTES[node.type]&.then {|open, close| %(#{open}#{node.text}#{close}) } || node.text
      end
      encode({ 'name' => 'span', 'type' => 'inline', 'variant' => variant, 'form' => 'constrained' }, node.text)
    end

    # The target is decoded like the text: it is the URL or reference, not its HTML form.
    def convert_inline_anchor node
      case node.type
      when :link
        encode({ 'name' => 'ref', 'type' => 'inline', 'variant' => 'link', 'target' => (AsciidocTck.decode_text node.target) }, node.text)
      when :xref
        encode({ 'name' => 'ref', 'type' => 'inline', 'variant' => 'xref', 'target' => (AsciidocTck.decode_text (node.attr 'refid') || node.target) }, node.text)
      # inline anchors and bibliography anchors have no ASG node yet: the text HTML shows
      when :ref
        ''
      when :bibref
        %([#{node.reftext || node.id}])
      else
        node.text || ''
      end
    end

    def convert_inline_break node
      node.text
    end

    def convert_inline_callout node
      %(&lt;#{node.text}&gt;)
    end

    def convert_inline_button node
      node.text
    end

    def convert_inline_kbd node
      ((node.attr 'keys') || []).join '+'
    end

    def convert_inline_menu node
      [(node.attr 'menu'), *(node.attr 'submenus'), (node.attr 'menuitem')].compact.join ' > '
    end

    def convert_inline_footnote node
      node.text || ''
    end

    def convert_inline_image node
      (node.attr 'alt') || ''
    end

    def convert_inline_indexterm node
      node.type == :visible ? node.text : ''
    end
  end

  # Asciidoctor does not keep the constrained/unconstrained distinction on the
  # quoted Inline node, so record it from the scope passed to convert_quoted_text.
  # The first marker in the returned string is the one this call created.
  module QuotedTextScope
    def convert_quoted_text match, type, scope
      result = super
      document.converter.nodes[$1.to_i]['form'] = scope.to_s if MARKER_START_RX =~ result
      result
    end
  end
  Asciidoctor::AbstractNode.prepend QuotedTextScope

  # Record the attribute entries of the document header, in the order they're
  # processed; that's the information the ASG `attributes` property carries.
  module HeaderAttributeEntries
    def parse_document_header reader, document, header_only = false
      document.instance_variable_set :@tck_header_attributes, (Thread.current[:tck_header_attributes] = {})
      super
    ensure
      Thread.current[:tck_header_attributes] = nil
    end

    def store_attribute name, value, doc = nil, attrs = nil
      result = super
      if (recorded = Thread.current[:tck_header_attributes]) && doc && Array === result
        recorded[result[0]] = result[1]
      end
      result
    end
  end
  Asciidoctor::Parser.singleton_class.prepend HeaderAttributeEntries

  CURVED_QUOTES = { double: ['&#8220;', '&#8221;'], single: ['&#8216;', '&#8217;'] }

  module_function

  # Character references in the converted text: the special characters, and the numeric ones
  # that replacements (and the source) give. Other named ones are left as is.
  def decode_text text
    text.gsub(/&(?:(lt|gt|amp)|#(\d+)|#x(\h+));/) { $1 ? ENTITIES[$1] : ($2 ? $2.to_i : $3.to_i(16)).chr(Encoding::UTF_8) }
  end

  # Turn a substituted string containing markers into an array of ASG inlines.
  def parse_inlines str, nodes
    pos = 0
    parse_seq = lambda do
      result = []
      text = +''
      flush = lambda do
        result << { 'name' => 'text', 'type' => 'string', 'value' => (decode_text text) } unless text.empty?
        text = +''
      end
      while pos < str.length
        ch = str[pos]
        if ch == '<' && str[pos + 1] == OPEN
          flush.call
          sep = str.index SEP, pos
          node = nodes[str[(pos + 2)...sep].to_i].dup
          pos = sep + 2
          node['inlines'] = parse_seq.call
          pos += 3 # skip <CLOSE>
          result << node
        elsif ch == '<' && str[pos + 1] == CLOSE
          break
        else
          text << ch
          pos += 1
        end
      end
      flush.call
      result
    end
    parse_seq.call
  end

  class AsgBuilder
    def initialize doc
      @doc = doc
      @source_lines = doc.source_lines || []
      @file_lines = {}
    end

    # The lines of the file a block comes from: the document, or an included file.
    # NOTE: with a lines= or tag= include, Asciidoctor numbers the selected lines in sequence,
    # so the line numbers don't match the file past a gap.
    def lines_of node
      return @source_lines unless (file = node.source_location&.file)
      @file_lines[file] ||= begin
        File.readlines file, chomp: true
      rescue SystemCallError
        []
      end
    end

    def inlines str
      str.nil_or_empty? ? [] : (AsciidocTck.parse_inlines str, @doc.converter.nodes)
    end

    # The line at which a block starts. Inside a list item, Asciidoctor's lineno can point at
    # the block's metadata lines ([source,js], .Title) or a blank line before it, so skip those.
    def source_line node
      return unless (lineno = node.lineno)
      # A block whose first line comes from an include (a delimited block around an include
      # directive) gets the line before the first line of the included file: it starts on the
      # line before the include directive in the document.
      # With a tag= or lines= include, the lines are numbered from the first one selected, so a
      # verbatim block (whose content holds no other block) from an included file starts there
      # too when a delimiter comes right before the include directive.
      if (path = node.source_location&.path) && (lineno < 1 || ([:listing, :literal, :pass].include? node.context)) &&
          (idx = @source_lines.index {|l| (l.start_with? 'include::') && ((@doc.sub_attributes l).include? path) }) && idx > 0
        return @source_lines[idx - 1] if lineno < 1 || DELIMITER_RX.match?(@source_lines[idx - 1].rstrip)
      end
      lines = lines_of node
      idx = lineno - 1
      idx += 1 while (line = lines[idx]) && METADATA_LINE_RX.match?(line.rstrip) && lines[idx + 1]
      lines[idx]
    end

    # Asciidoctor does not keep the delimiter or the form of a block; recover
    # them from the source line at which the block starts.
    def form_of node
      if (line = source_line node)
        # a delimiter given by a single-line conditional, e.g. ifdef::asciidoctor[--]
        line = $1 if SINGLE_LINE_CONDITIONAL_RX =~ line.rstrip
        if (m = DELIMITER_RX.match line.rstrip) && !([:simple, :empty].include? node.content_model)
          return { 'form' => 'delimited', 'delimiter' => m[1] }
        end
        return { 'form' => 'indented' } if node.context == :literal && (line.start_with? ' ', "\t")
      end
      { 'form' => 'paragraph' }
    end

    def document
      doc = @doc
      asg = { 'name' => 'document', 'type' => 'block' }
      header_attributes = (doc.instance_variable_get :@tck_header_attributes) || {}
      if doc.header? || !header_attributes.empty?
        asg['attributes'] = header_attributes.reject {|name, _| HEADER_DERIVED_ATTRS.match? name }
      end
      if doc.header?
        header = { 'title' => (inlines doc.header.title) }
        authors = doc.authors.map do |author|
          {
            'fullname' => author.name,
            'initials' => author.initials,
            'firstname' => author.firstname,
            'middlename' => author.middlename,
            'lastname' => author.lastname,
            'address' => author.email,
          }.compact
        end
        header['authors'] = authors unless authors.empty?
        asg['header'] = header
      end
      asg['blocks'] = blocks doc.blocks
      asg
    end

    def blocks blocks
      blocks.flat_map do |block|
        # the preamble is a construct of Asciidoctor, not of the language
        block.context == :preamble ? (blocks block.blocks) : [(self.block block)]
      end
    end

    def common node, asg
      asg['id'] = node.id if node.id
      asg['title'] = inlines node.title if node.context != :section && node.context != :floating_title && node.title?
      if (metadata = metadata node)
        asg['metadata'] = metadata
      end
      asg
    end

    def metadata node
      attributes = {}
      options = []
      node.attributes.each do |key, val|
        next if val.nil?
        key = key.to_s
        if key.end_with? '-option'
          options << (key.slice 0, key.length - 7)
        elsif /\A\d+\z/.match? key
          attributes[%($#{key})] = val.to_s
        # Asciidoctor turns some values into numbers (e.g. the start of an ordered list)
        elsif !(INTERNAL_BLOCK_ATTRS.include? key) && (String === val || Integer === val)
          attributes[key] = val.to_s
        end
      end
      roles = node.roles
      return if attributes.empty? && options.empty? && roles.empty?
      { 'attributes' => attributes, 'options' => options, 'roles' => roles }
    end

    def block node
      # attribute entries in the body take effect when the block is converted
      @doc.playback_attributes node.attributes
      asg = { 'name' => node.context.to_s, 'type' => 'block' }
      case node.context
      when :section
        asg.update 'name' => 'section', 'title' => (inlines node.title), 'level' => node.level
        common node, asg
        asg['blocks'] = blocks node.blocks
        asg
      when :floating_title
        asg.update 'name' => 'heading', 'title' => (inlines node.title), 'level' => node.level
        common node, asg
      when :paragraph
        common node, asg
        asg['inlines'] = inlines node.content
        asg
      when :listing, :literal, :pass, :stem, :verse
        asg.update form_of node
        common node, asg
        asg['inlines'] = inlines node.content
        asg
      when :admonition
        form = form_of node
        asg.update form
        asg['variant'] = node.attr 'name'
        common node, asg
        asg['blocks'] = node.content_model == :compound ?
          (blocks node.blocks) :
          [{ 'name' => 'paragraph', 'type' => 'block', 'inlines' => (inlines node.content) }]
        asg
      when :example, :sidebar, :open, :quote
        # A styled paragraph ([quote], [sidebar], ...) has simple content and no
        # child blocks; per SDR-003 its text becomes a paragraph inside the block.
        form = form_of node
        asg.update form
        common node, asg
        asg['blocks'] = node.content_model == :compound ?
          (blocks node.blocks) :
          [{ 'name' => 'paragraph', 'type' => 'block', 'inlines' => (inlines node.content) }]
        asg
      when :ulist, :olist, :colist
        items = node.items
        asg['name'] = 'list'
        asg['variant'] = { ulist: 'unordered', olist: 'ordered', colist: 'callout' }[node.context]
        asg['marker'] = items[0]&.marker
        common node, asg
        asg['items'] = items.map do |item|
          item_asg = { 'name' => 'listItem', 'type' => 'block', 'marker' => item.marker, 'principal' => (inlines item.text) }
          common item, item_asg
          item_blocks = blocks item.blocks
          item_asg['blocks'] = item_blocks unless item_blocks.empty?
          item_asg
        end
        asg
      when :dlist
        asg['items'] = node.items.map do |terms, desc|
          item_asg = { 'name' => 'dlistItem', 'type' => 'block', 'marker' => (DLIST_TERM_RX.match (source_line terms[0]) || '')&.[](1) }
          item_asg['terms'] = terms.map {|term| inlines term.text }
          if desc
            item_asg['principal'] = inlines desc.text if desc.text?
            desc_blocks = blocks desc.blocks
            item_asg['blocks'] = desc_blocks unless desc_blocks.empty?
          end
          item_asg
        end
        asg['marker'] = asg['items'][0]&.[]('marker')
        common node, asg
      when :thematic_break, :page_break
        asg.update 'name' => 'break', 'variant' => (node.context == :page_break ? 'page' : 'thematic')
        common node, asg
      when :image, :video, :audio
        asg.update 'form' => 'macro', 'target' => (node.attr 'target')
        common node, asg
      when :toc
        asg['form'] = 'macro'
        common node, asg
      else # e.g. table, which the ASG schema does not define yet
        asg.update form_of node
        common node, asg
      end
    end
  end

  # Runs only the preprocessor over the request contents and returns the output
  # line stream, each line with the source path and line number it comes from.
  # Asciidoctor's own PreprocessorReader does the work: after peek_line has
  # processed any directives ahead of the next line, the cursor points at it.
  def preprocess request, options
    doc = Asciidoctor.load '', (options.merge parse: false)
    path = request['path']
    reader = Asciidoctor::PreprocessorReader.new doc, request['contents'], (Asciidoctor::Reader::Cursor.new nil, '.', path), normalize: true
    lines = []
    while reader.has_more_lines?
      cursor = reader.cursor
      lines << { 'text' => reader.read_line, 'path' => cursor.path, 'line' => cursor.lineno }
    end
    { 'lines' => lines }
  end

  def main
    # read the request as UTF-8 whatever the locale (LANG may be unset)
    request = JSON.parse $stdin.read.force_encoding Encoding::UTF_8
    # the TCK passes attribute values as strings, true (set) or false/null (unset)
    request_attributes = ((request['options'] || {})['attributes'] || {}).transform_values {|val| val == true ? '' : val }
    options = {
      safe: :safe,
      sourcemap: true,
      backend: 'tck-asg',
      # section ids are only part of the ASG when given explicitly
      attributes: { 'sectids' => nil }.merge(request_attributes),
    }
    asg = with_additional_files request, options do |options|
      if request['type'] == 'preprocessor'
        preprocess request, options
      elsif request['type'] == 'inline'
        doc = Asciidoctor.load '', options
        parse_inlines (doc.apply_subs request['contents']), doc.converter.nodes
      else
        AsgBuilder.new(Asciidoctor.load request['contents'], options).document
      end
    end
    $stdout.write JSON.generate asg
  end

  # Yields the options with the supplemental files of the test, if it has some, in the
  # directory includes resolve against.
  def with_additional_files request, options
    return yield options if (files = request['additionalFiles'] || []).empty?
    Dir.mktmpdir 'asciidoc-tck' do |dir|
      files.each do |file|
        path = File.expand_path file['path'], dir
        raise %(path outside of the root of the test: #{file['path']}) unless path.start_with? dir + '/'
        FileUtils.mkdir_p File.dirname path
        File.write path, file['contents']
      end
      yield options.merge base_dir: dir
    end
  end
end

AsciidocTck.main
