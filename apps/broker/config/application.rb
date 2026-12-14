require_relative "boot"

require "rails"
require "active_record/railtie"
require "action_controller/railtie"
require "rails/test_unit/railtie"

Bundler.require(*Rails.groups)

module Broker
  class Application < Rails::Application
    config.load_defaults 8.1
    config.api_only = true
    config.log_level = :info
    config.action_controller.wrap_parameters_by_default = false
    config.active_record.dump_schema_after_migration = false
    config.active_record.maintain_test_schema = false
    config.filter_parameters += %i[authorization launch lease pulse command pane_token model_token sealed proof ticket input messages tools system secret token]
  end
end
