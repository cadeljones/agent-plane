require "fileutils"
require "open3"
require "yaml"

ROOT = File.expand_path("..", __dir__)
OUT = File.join(ROOT, "tmp", "models")

def tla2tools
  ENV.fetch("TLA2TOOLS") { File.join(`mise where http:tla2tools`.strip, "tla2tools.jar") }
end

BLOCKS = {"INVARIANTS" => "INVARIANT", "PROPERTIES" => "PROPERTY"}

def block(cfg, header)
  cfg.lines.drop_while { |line| line.strip != header }.drop(1)
    .take_while { |line| line.start_with?(" ") }.map(&:strip)
end

def rules(cfg)
  BLOCKS.keys.flat_map { |header| block(cfg, header) }
end

def single_rule_config(cfg, rule)
  kind = BLOCKS.find { |header, _| block(cfg, header).include?(rule) }.last
  kept = cfg.lines.reject { |line| BLOCKS.key?(line.strip) || rules(cfg).include?(line.strip) }
  kept.join + "#{kind} #{rule}\n"
end

def violated?(output, rule)
  ["Invariant #{rule} is violated", "Action property #{rule} is violated", "Temporal properties were violated"]
    .any? { |message| output.include?(message) }
end

def check(model, name, cfg, rule)
  dir = File.join(OUT, name, rule)
  FileUtils.rm_rf(dir)
  FileUtils.mkdir_p(dir)
  FileUtils.cp(Dir[File.join(model, "*.tla")], dir)
  File.write(File.join(dir, "#{name}.cfg"), single_rule_config(cfg, rule))
  output, status = Open3.capture2e("java", "-XX:+UseParallelGC", "-cp", tla2tools, "tlc2.TLC",
    "-workers", "auto", "-metadir", "states", "#{name}.tla", chdir: dir)
  File.write(File.join(dir, "tlc.out"), output)
  return :breaks if violated?(output, rule)
  status.success? ? :holds : :error
end

def coverage(model)
  YAML.safe_load_file(File.join(model, "coverage.yml")).fetch("rules")
end

def coverage_errors(checked, covered)
  (checked - covered).map { |rule| "   #{rule}: in the .cfg, but not in coverage.yml" } +
    (covered - checked).map { |rule| "   #{rule}: in coverage.yml, but not in the .cfg" }
end

def verdict(result, known)
  return "error, see tmp/models" if result == :error
  return "holds, but coverage.yml says it breaks" if result == :holds && known
  return "breaks, NOT in coverage.yml" if result == :breaks && !known
  (result == :breaks) ? "breaks, a known finding" : "holds"
end

def check_rules(model, name, cfg, covered)
  rules(cfg).map do |rule|
    line = verdict(check(model, name, cfg, rule), covered.dig(rule, "breaks"))
    puts "   #{rule}: #{line}"
    line == "holds" || line.end_with?("known finding")
  end.all?
end

def check_model(model)
  cfg_path = Dir[File.join(model, "*.cfg")].first
  name = File.basename(cfg_path, ".cfg")
  cfg = File.read(cfg_path)
  covered = coverage(model)
  puts "== #{name}"
  errors = coverage_errors(rules(cfg), covered.keys)
  puts errors
  check_rules(model, name, cfg, covered) && errors.empty?
end

models = ARGV.empty? ? Dir[File.join(ROOT, "spec", "models", "*")].select { |path| File.directory?(path) }.sort : ARGV
exit(models.map { |model| check_model(model.chomp("/")) }.all?)
