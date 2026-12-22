# frozen_string_literal: true

# Writes crates/asciidocrs-html/data/font-awesome-icons.tsv, the codes of the icons of Font
# Awesome by name, from the tables of asciidoctor-epub3 (icons.yml, and shims.yml for the names
# of version 4). Run it when they change upstream:
#
#   ruby scripts/epub-icons.rb

require 'yaml'

root = File.expand_path '..', __dir__
awesome = File.join root, '../asciidoctor-epub3/data/fonts/awesome'
icons = YAML.safe_load_file File.join(awesome, 'icons.yml')
shims = YAML.safe_load_file File.join(awesome, 'shims.yml')
codes = icons.to_h { |name, icon| [name.to_s, icon['unicode']] }
shims.each do |name, shim|
  code = icons.dig shim['name'], 'unicode'
  warn "no icon for the old name #{name}" unless code
  codes[name.to_s] = code if code
end
out = File.join root, 'crates/asciidocrs-html/data/font-awesome-icons.tsv'
File.write out, codes.sort.map { |name, code| "#{name}\t#{code}\n" }.join
