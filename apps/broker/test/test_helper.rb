ENV["RAILS_ENV"] ||= "test"
ENV["BROKER_SANDBOX_CAPABILITY_SECRET"] ||= "test-broker-sandbox-capability-secret"
require_relative "../config/environment"
require "rails/test_help"
