class ComputeCapacity
  def self.check!(settings, now, cpus, memory_mib)
    used = [SandboxLease, HarnessLease].map do |model|
      model.where("expires_at > ?", now)
        .pick(Arel.sql("COALESCE(SUM(cpus), 0)"), Arel.sql("COALESCE(SUM(memory_mib), 0)"))
    end
    if cpus + used.sum(&:first) > settings.max_cpus || memory_mib + used.sum(&:last) > settings.max_memory_mib
      raise SandboxLaunch::CapacityExhausted
    end
  end
end
