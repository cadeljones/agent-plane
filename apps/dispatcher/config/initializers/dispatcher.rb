require_relative "../../lib/dispatcher_configuration"

ActionDispatch::Request.parameter_parsers = {}
Rails.application.config.x.dispatcher = DispatcherConfiguration.new(ENV) unless Rails.env.test?
