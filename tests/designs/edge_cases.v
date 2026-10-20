module edge_cases(input a, input b, input c, input unused,
                  output y0, output y1, output y2, output y3, output y4, output y5);
  assign y0 = 1'b0;
  assign y1 = a;
  assign y2 = ~a;
  assign y3 = ~(a & b);
  assign y4 = ~(a & b);
  assign y5 = a ^ b ^ c;
endmodule
