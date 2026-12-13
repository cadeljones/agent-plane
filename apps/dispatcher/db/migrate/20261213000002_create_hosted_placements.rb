class CreateHostedPlacements < ActiveRecord::Migration[8.1]
  def change
    create_table :hosted_placements do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :operation_id, null: false
      t.string :launch_digest, null: false
      t.string :project, null: false
      t.string :compartment, null: false
      t.string :policy_revision, null: false
      t.string :repository, null: false
      t.string :session_id, null: false
      t.string :harness, null: false
      t.string :interface, null: false
      t.string :model_id, null: false
      t.string :sandbox_id
      t.string :resume_from
      t.string :harness_id
      t.string :status, null: false
      t.timestamps

      t.index %i[broker_id operation_id], unique: true
      t.index %i[broker_id harness_id], unique: true
      t.index %i[broker_id session_id id]
    end
  end
end
