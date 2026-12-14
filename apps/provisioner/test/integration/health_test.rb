require_relative "../test_helper"

class HealthTest < ActionDispatch::IntegrationTest
  test "GET /health is unauthenticated and returns 200 ok after DB check" do
    get "/health"
    assert_response :ok
    assert_equal({"status" => "ok"}, response.parsed_body)
    assert_equal "no-store", response.headers["Cache-Control"]
  end
end
