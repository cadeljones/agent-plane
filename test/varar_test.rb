# frozen_string_literal: true

require "minitest/autorun"
require "varar/minitest"
require_relative "varar/spec_rules"

# Run Varar across SECURITY.md and spec/**/*.md so every bound sentence in
# test/varar/*.steps.rb stays verbatim-synchronized with the pristine spec.
Varar::Minitest.generate_tests(Object, root: File.expand_path("..", __dir__))

class SpecRulesIntegrityTest < Minitest::Test
  ROOT = File.expand_path("..", __dir__)

  def test_every_rule_references_an_existing_spec_and_verbatim_sentences
    refute_empty SpecRules.all_rules, "expected SpecRules to register rules"

    SpecRules.all_rules.each_value do |rule|
      rel_path = rule.spec.split("#", 2).first
      full_path = File.join(ROOT, rel_path)
      assert File.exist?(full_path), "Rule #{rule.id} references missing file #{rel_path}"

      content = File.read(full_path)
      rule.sentences.each do |sentence|
        assert_includes content, sentence,
          "Rule #{rule.id} sentence not found verbatim in #{rel_path}:\n  #{sentence}"
      end

      rule.files.each do |entry|
        impl_path, range = entry.split("#", 2)
        full_impl = File.join(ROOT, impl_path)
        assert File.exist?(full_impl),
          "Rule #{rule.id} links to missing implementation file #{impl_path}"

        if range && range =~ /\AL(\d+)(?:-L(\d+))?\z/
          start_line = Regexp.last_match(1).to_i
          end_line = (Regexp.last_match(2) || start_line).to_i
          line_count = File.foreach(full_impl).count
          assert start_line >= 1 && end_line >= start_line && end_line <= line_count,
            "Rule #{rule.id} line range #{entry} out of bounds (file has #{line_count} lines)"
        end
      end
    end

    SpecRules.all_aliases.each do |al|
      assert SpecRules.all_rules.key?(al.rule_id),
        "Alias in #{al.spec} references unknown rule #{al.rule_id}"
      rel_path = al.spec.split("#", 2).first
      full_path = File.join(ROOT, rel_path)
      assert File.exist?(full_path), "Alias references missing file #{rel_path}"
      content = File.read(full_path)
      al.sentences.each do |sentence|
        assert_includes content, sentence,
          "Alias for #{al.rule_id} sentence not found verbatim in #{rel_path}:\n  #{sentence}"
      end
    end
  end
end
