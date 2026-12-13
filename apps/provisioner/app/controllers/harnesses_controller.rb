class HarnessesController < PlacementController
  before_action :load_harness, except: :create

  def create
    create_placement(HarnessLease, HarnessOperation, :harness_id) do |harness_id|
      runtime.create_harness(@compact, harness_id: harness_id)
    end
  end

  def show
    forward_result(runtime.show_harness(@placement_id))
  end

  def suspend
    HarnessLease.verify_suspend(@compact, configuration, @placement_id)
    forward_result(runtime.suspend_harness(@compact, harness_id: @placement_id))
  end

  private

  def load_harness
    load_placement(HarnessOperation, :harness_id, :unknown_harness)
  end
end
