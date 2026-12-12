class AddDispatchDeadline < ActiveRecord::Migration[8.1]
  def change
    add_column :sandbox_operations, :dispatch_deadline, :datetime
  end
end
