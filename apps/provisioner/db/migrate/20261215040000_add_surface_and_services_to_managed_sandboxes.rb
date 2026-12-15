class AddSurfaceAndServicesToManagedSandboxes < ActiveRecord::Migration[8.1]
  def change
    change_table :managed_sandboxes, bulk: true do |t|
      t.string :compute_surface
      t.text :services_json
    end
  end
end
