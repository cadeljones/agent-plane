threads_count = Integer(ENV.fetch("RAILS_MAX_THREADS", "5"), 10)
threads threads_count, threads_count
bind "tcp://#{ENV.fetch('BROKER_BIND', '127.0.0.1')}:#{Integer(ENV.fetch('PORT', '4060'), 10)}"
