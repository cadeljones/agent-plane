require_relative "../../lib/provisioner_configuration"

ActionDispatch::Request.parameter_parsers = {}
Rails.application.config.x.provisioner = ProvisionerConfiguration.new(ENV) unless Rails.env.test?
