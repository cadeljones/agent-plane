class AuthorizeOnDemandWorkspaces < ActiveRecord::Migration[8.1]
  def change
    add_column :harness_leases, :workspace_seconds, :integer
  end
end
