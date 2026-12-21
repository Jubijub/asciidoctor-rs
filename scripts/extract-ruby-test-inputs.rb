# Extracts the AsciiDoc inputs of Asciidoctor's own test suite (the heredocs and
# string literals of ../asciidoctor/test/*_test.rb) and prints them as JSON:
# [{"file": "blocks_test.rb", "line": 12, "contents": "..."}, ...].
#
# Ruby's parser (Prism) gives each literal's exact value (squiggly heredoc
# dedent, escapes). Interpolated literals (#{...}) are skipped: their value is
# only known at run time.
require 'json'
require 'prism'

test_dir = ARGV[0] || File.expand_path('../../asciidoctor/test', __dir__)
inputs = []

walk = lambda do |node, file|
  case node
  when Prism::InterpolatedStringNode
    # Prism splits a squiggly heredoc into one part per line when its lines have
    # different indentations; without interpolation the parts are its value
    if node.parts.all? {|part| Prism::StringNode === part }
      value = node.parts.map(&:unescaped).join
      if node.opening_loc&.slice.to_s.start_with?('<<') || value.include?("\n")
        inputs << { 'file' => file, 'line' => node.location.start_line, 'contents' => value } if value.valid_encoding?
      end
      return
    end
  when Prism::StringNode
    opening = node.opening_loc&.slice.to_s
    value = node.unescaped
    # heredocs, plus multi-line quoted strings; single-line strings are mostly
    # not documents (xpath expressions, attribute values, file names)
    if opening.start_with?('<<') || value.include?("\n")
      inputs << { 'file' => file, 'line' => node.location.start_line, 'contents' => value } if value.valid_encoding?
    end
  end
  node.compact_child_nodes.each {|child| walk.call child, file }
end

Dir[File.join(test_dir, '*_test.rb')].sort.each do |path|
  walk.call Prism.parse_file(path).value, File.basename(path)
end

inputs.uniq! {|i| i['contents'] }
puts JSON.generate(inputs)
