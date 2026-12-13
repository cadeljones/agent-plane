# frozen_string_literal: true

require_relative "spec_rules"

# Aliases top-level claims in README.md directly to their canonical spec and
# security rules so status lives in one place with zero double-counting.
module ReadmeSteps
  ALIASES = [
    SpecRules.alias_rule(
      "CAP-MODEL-GATEWAY-BUDGETS",
      spec: "README.md#whats-agent-plane",
      sentences: ["Budgets, for tokens"]
    ),
    SpecRules.alias_rule(
      "CAP-MCP-CONFIG-DRIVEN-TOOLKITS",
      spec: "README.md#whats-agent-plane",
      sentences: ["MCP tool use policies."]
    ),
    SpecRules.alias_rule(
      "SANDBOX-MULTI-SANDBOX-PER-SESSION",
      spec: "README.md#whats-agent-plane",
      sentences: [
        "The ability to create 1-to-infinite subagents or collaborator agents with arbitrarily scalable compute backing them"
      ]
    ),
    SpecRules.alias_rule(
      "SEC-P01-CREDENTIALS-IN-BROKER",
      spec: "README.md#whats-agent-plane",
      sentences: ["Isolation from secret values, such as API keys"]
    ),
    SpecRules.alias_rule(
      "SANDBOX-PREVIEW-TUNNELS",
      spec: "README.md#whats-agent-plane",
      sentences: ["Tunnels out from the agents' sandbox, e.g. for preview environments"]
    ),
    SpecRules.alias_rule(
      "DISP-TEMPLATE-CATALOG",
      spec: "README.md#deploy-an-agent-with-one-file",
      sentences: [
        "In agent-plane, an agent is defined by it's **template**, which is a single file in the template catalog, such as `templates/web-app-dev.yml`:"
      ]
    ),
    SpecRules.alias_rule(
      "SEC-P02-IDENTITY-ONLY-SECRET",
      spec: "README.md#paranoid-security-without-terrible-ux",
      sentences: ["Agents only get one secret: their own session identity."]
    ),
    SpecRules.alias_rule(
      "CLI-AP-HARNESS-ZERO-FLAG",
      spec: "README.md#client-neutral",
      sentences: [
        "Claude Code, Codex, OpenCode or Pi running on your local laptop (as a \"head\", with all tool calls running inside an agent-plane worker's \"hands\")"
      ]
    ),
    SpecRules.alias_rule(
      "CLI-GUI-INTEGRATION",
      spec: "README.md#client-neutral",
      sentences: ["ADEs like T3Code, bb, Orca, Herdr Paseo and Conductor"]
    ),
    SpecRules.alias_rule(
      "CLI-API-CLIENT",
      spec: "README.md#client-neutral",
      sentences: ["Software factories like Fabro"]
    ),
    SpecRules.alias_rule(
      "CLI-MESSAGE-ACCOUNT-LINK",
      spec: "README.md#client-neutral",
      sentences: ["Messaging channels like Slack, Telegram, and Whatsapp."]
    ),
    SpecRules.alias_rule(
      "CAP-IMMUTABLE-AUDIT-LOG",
      spec: "README.md#complete-observability",
      sentences: [
        "All your session logs",
        "Every MCP tool call",
        "Every LLM inference call"
      ]
    )
  ].freeze
end

by_sentence = Hash.new { |h, k| h[k] = [] }
ReadmeSteps::ALIASES.each do |al|
  al.sentences.each { |sentence| by_sentence[sentence] << al.rule_id }
end

steps(-> { {} }) do
  by_sentence.each do |sentence, ids|
    sensor(SpecRules.escape_cucumber(sentence)) do |_state, *slots|
      ids.each { |id| SpecRules.verify!(id) }
      slots.empty? ? nil : (slots.size == 1 ? slots.first : slots)
    end
  end
end
