thread_count = Integer(ENV.fetch("RAILS_MAX_THREADS", 5))
threads thread_count, thread_count

bind "tcp://#{ENV.fetch("BIND_ADDRESS", "127.0.0.1")}:#{ENV.fetch("PORT", 3000)}"
