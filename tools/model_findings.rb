require "yaml"

findings = Dir[File.join(__dir__, "..", "spec", "models", "*", "coverage.yml")].sort.flat_map do |path|
  model = File.basename(File.dirname(path))
  YAML.safe_load_file(path).fetch("rules").filter_map do |rule, entry|
    "  #{model} #{rule}: #{entry["breaks"]}" if entry["breaks"]
  end
end

puts "Spec models: #{findings.size} open findings. Run mise run models to check them."
puts findings
