class WidenSandboxLeaseResourceBounds < ActiveRecord::Migration[8.1]
  def up
    remove_check_constraint :sandbox_leases, name: "sandbox_lease_resource_bounds"
    add_check_constraint :sandbox_leases,
      "cpus BETWEEN 1 AND 64 AND memory_mib BETWEEN 256 AND 131072",
      name: "sandbox_lease_resource_bounds"
  end

  def down
    remove_check_constraint :sandbox_leases, name: "sandbox_lease_resource_bounds"
    add_check_constraint :sandbox_leases,
      "cpus BETWEEN 1 AND 4 AND memory_mib BETWEEN 256 AND 4096",
      name: "sandbox_lease_resource_bounds"
  end
end
