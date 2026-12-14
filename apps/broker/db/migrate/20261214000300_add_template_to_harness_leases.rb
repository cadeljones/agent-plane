class AddTemplateToHarnessLeases < ActiveRecord::Migration[8.1]
  def change
    add_column :harness_leases, :template, :string
  end
end
